//! Apply current recall at read time, including during replay.
use super::*;
use chrono::{DateTime, NaiveDate, Utc};

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) struct Memory {
    #[serde(rename = "type")]
    kind: String,
    status: String,
    visibility: String,
    #[serde(rename = "page_resource")]
    pub page_resource: String,
    promotion_status: Option<String>,
    valid_from: Option<String>,
    valid_to: Option<String>,
}
fn instant(s: &str) -> Result<DateTime<Utc>> {
    if let Ok(day) = s.parse::<NaiveDate>() {
        return Ok(day.and_time(chrono::NaiveTime::MIN).and_utc());
    }
    Ok(DateTime::parse_from_rfc3339(s)?.to_utc())
}
pub(super) fn current<'a>(
    data: &'a str,
    kind: &str,
    at: DateTime<Utc>,
) -> Result<Option<(Memory, &'a str, &'a str)>> {
    let (header, body) = data
        .strip_prefix("---\n")
        .and_then(|s| s.split_once("\n---\n"))
        .context("invalid memory header")?;
    let m: Memory = serde_yaml_ng::from_str(header)?;
    if m.kind != kind
        || m.status != "approved"
        || m.visibility != "private"
        || m.promotion_status.as_deref() == Some("elevated")
        || m.valid_from
            .as_deref()
            .map(instant)
            .transpose()?
            .is_some_and(|t| t > at)
        || m.valid_to
            .as_deref()
            .map(instant)
            .transpose()?
            .is_some_and(|t| t <= at)
    {
        return Ok(None);
    }
    ensure!(
        m.page_resource
            .strip_prefix("urn:visionflow:page:")
            .is_some_and(|x| !x.is_empty()),
        "missing page identity"
    );
    Ok(Some((m, header, body)))
}
pub(super) fn procedure(cli: &Cli, at: DateTime<Utc>) -> Result<(Query, Value)> {
    let data = read(
        cli.procedure
            .as_ref()
            .context("supply --procedure and --sha256")?,
        64 << 10,
    )?;
    let digest = hash(&data);
    ensure!(cli.sha256.as_ref() == Some(&digest), "procedure changed");
    let (page, _, body) =
        current(&data, "Procedure", at)?.context("procedure is not current and approved")?;
    let mut parts = body.split("```grounded-task\n");
    parts.next();
    let (recipe, _) = parts
        .next()
        .and_then(|s| s.split_once("\n```"))
        .context("missing grounded-task block")?;
    ensure!(parts.next().is_none(), "ambiguous procedure");
    Ok((
        serde_json::from_str(recipe)?,
        json!({"page":page.page_resource,"sha256":digest}),
    ))
}
