//! Caller tokens — the opt-in bearer gate in front of every route but `GET /health`.
//!
//! Off unless `LOOM_AUTH_TOKENS_FILE` names a file. Each line of that file is
//! `<name> <scope> <sha256-hex of the token>`; the Loom holds only hashes, so
//! the file being read does not hand out a working credential. A presented
//! token is hashed with SHA-256 and compared against every entry in constant
//! time.
//!
//! Nothing in this module writes a token or a hash to a log or an error
//! message: a refused line is named by its number, never quoted, because the
//! commonest mistake is pasting the raw token where its hash belongs.
//!
//! The operator-facing description is `docs/auth-and-signed-attest.md`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use axum::http::HeaderValue;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::Config;

/// What a caller may do. `Attest` implies `Read`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every route except the ledger write.
    Read,
    /// `Read`, plus `POST /loom/attest`.
    Attest,
}

impl Scope {
    /// Whether a caller holding `self` may use a route that needs `needed`.
    #[must_use]
    pub fn allows(self, needed: Self) -> bool {
        matches!((self, needed), (Self::Attest, _) | (Self::Read, Self::Read))
    }

    /// The spelling used in the token file.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Attest => "attest",
        }
    }
}

impl FromStr for Scope {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "read" => Ok(Self::Read),
            "attest" => Ok(Self::Attest),
            _ => Err(()),
        }
    }
}

/// An authenticated caller, as the guard attaches it to the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    /// The name from the token file. Safe to log.
    pub name: String,
    /// What this caller may do.
    pub scope: Scope,
}

struct Entry {
    name: String,
    scope: Scope,
    token_sha256: [u8; 32],
}

/// The loaded token file: caller names, scopes and token hashes.
pub struct CallerTokens {
    entries: Vec<Entry>,
}

/// Names and scopes only — the hashes stay out of every `{:?}`.
impl fmt::Debug for CallerTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.entries.iter().map(|e| (&e.name, e.scope.as_str())))
            .finish()
    }
}

impl CallerTokens {
    /// Read and validate the token file.
    ///
    /// # Errors
    /// [`TokensFileError`] when the file cannot be read, is not a regular
    /// file, is readable by group or others, holds no entry, or has a line
    /// that is not `<name> <scope> <sha256-hex>`.
    pub fn load(path: &Path) -> Result<Self, TokensFileError> {
        use std::io::Read as _;

        let unreadable = |source| TokensFileError::Unreadable {
            path: path.to_path_buf(),
            source,
        };
        // Permissions are read from the open handle, so the file that was
        // checked is the file that is read.
        let mut file = std::fs::File::open(path).map_err(unreadable)?;
        let metadata = file.metadata().map_err(unreadable)?;
        if !metadata.is_file() {
            return Err(TokensFileError::NotAFile {
                path: path.to_path_buf(),
            });
        }
        check_private(path, &metadata)?;
        let mut text = String::new();
        file.read_to_string(&mut text).map_err(unreadable)?;
        Self::parse(&text)
    }

    /// Parse the file's text. `#` comments and blank lines are skipped.
    ///
    /// # Errors
    /// [`TokensFileError::Malformed`] naming the line, or
    /// [`TokensFileError::Empty`] when no line declares a caller.
    pub fn parse(text: &str) -> Result<Self, TokensFileError> {
        let mut entries: Vec<Entry> = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let malformed = |reason| TokensFileError::Malformed {
                line: index + 1,
                reason,
            };
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split_whitespace().collect();
            let [name, scope, hash] = fields.as_slice() else {
                return Err(malformed("expected `<name> <scope> <sha256-hex>`"));
            };
            if !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            {
                return Err(malformed(
                    "the name may hold only letters, digits, `.`, `_` and `-`",
                ));
            }
            let scope: Scope = scope
                .parse()
                .map_err(|()| malformed("the scope must be `read` or `attest`"))?;
            let mut token_sha256 = [0_u8; 32];
            hex::decode_to_slice(hash, &mut token_sha256)
                .map_err(|_| malformed("the third field must be 64 hex characters (a SHA-256)"))?;
            if entries.iter().any(|e| e.name == *name) {
                return Err(malformed("this name is already declared"));
            }
            if entries.iter().any(|e| e.token_sha256 == token_sha256) {
                return Err(malformed("this token hash is already declared"));
            }
            entries.push(Entry {
                name: (*name).to_owned(),
                scope,
                token_sha256,
            });
        }
        if entries.is_empty() {
            return Err(TokensFileError::Empty);
        }
        Ok(Self { entries })
    }

    /// Who presented `token`, if anyone the file names did.
    ///
    /// The token is hashed and the hash compared against EVERY entry, each
    /// comparison in constant time and with no early exit, so how long a
    /// refusal takes says nothing about how close a guess came.
    #[must_use]
    pub fn identify(&self, token: &str) -> Option<Caller> {
        let presented = Sha256::digest(token.as_bytes());
        let mut matched: Option<&Entry> = None;
        for entry in &self.entries {
            let equal: bool = entry.token_sha256.ct_eq(presented.as_slice()).into();
            if equal {
                matched = Some(entry);
            }
        }
        matched.map(|entry| Caller {
            name: entry.name.clone(),
            scope: entry.scope,
        })
    }

    /// The configured caller names, in file order. For the start-up log line.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.name.as_str())
    }

    /// The scope the file gives `name`, if it lists that caller.
    #[must_use]
    pub fn scope_of(&self, name: &str) -> Option<Scope> {
        self.entries
            .iter()
            .find(|e| e.name == name)
            .map(|e| e.scope)
    }
}

/// The callers that may record an unsigned `expired` outcome while signed
/// attestations are on (`LOOM_ATTEST_EXPIRY_CALLERS`): names from the caller
/// token file, never tokens.
#[cfg(feature = "attest")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpiryCallers {
    names: Vec<String>,
}

#[cfg(feature = "attest")]
impl ExpiryCallers {
    /// Parse a comma-separated list of caller names.
    ///
    /// # Errors
    /// [`ExpiryCallersError::Empty`] when the list names nobody.
    pub fn parse(list: &str) -> Result<Self, ExpiryCallersError> {
        let mut names: Vec<String> = Vec::new();
        for name in list.split(',').map(str::trim).filter(|n| !n.is_empty()) {
            if !names.iter().any(|n| n == name) {
                names.push(name.to_owned());
            }
        }
        if names.is_empty() {
            return Err(ExpiryCallersError::Empty);
        }
        Ok(Self { names })
    }

    /// Whether the authenticated caller `name` may record an expiry.
    #[must_use]
    pub fn allows(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }

    /// The listed names, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    /// Check every name against the token file: each must be a caller it
    /// lists with the `attest` scope, or the setting could never be honoured.
    fn check_against(&self, tokens: &CallerTokens) -> Result<(), ExpiryCallersError> {
        for name in &self.names {
            match tokens.scope_of(name) {
                Some(scope) if scope.allows(Scope::Attest) => {}
                Some(_) => return Err(ExpiryCallersError::NotAttest(name.clone())),
                None => return Err(ExpiryCallersError::Unknown(name.clone())),
            }
        }
        Ok(())
    }
}

/// Why `LOOM_ATTEST_EXPIRY_CALLERS` was refused.
#[cfg(feature = "attest")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExpiryCallersError {
    /// The list names nobody.
    Empty,
    /// The token file lists no caller of this name.
    Unknown(String),
    /// The token file gives this caller the `read` scope only.
    NotAttest(String),
}

#[cfg(feature = "attest")]
impl fmt::Display for ExpiryCallersError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("it names no caller"),
            Self::Unknown(name) => write!(f, "the token file lists no caller named {name:?}"),
            Self::NotAttest(name) => {
                write!(f, "caller {name:?} has the `read` scope, not `attest`")
            }
        }
    }
}

#[cfg(feature = "attest")]
impl std::error::Error for ExpiryCallersError {}

#[cfg(unix)]
#[expect(
    clippy::verbose_bit_mask,
    reason = "`mode & 0o077` reads as the group and other permission bits; \
              `trailing_zeros() >= 6` does not"
)]
fn check_private(path: &Path, metadata: &std::fs::Metadata) -> Result<(), TokensFileError> {
    use std::os::unix::fs::PermissionsExt as _;

    let mode = metadata.permissions().mode() & 0o777;
    if mode & 0o077 == 0 {
        Ok(())
    } else {
        Err(TokensFileError::TooPermissive {
            path: path.to_path_buf(),
            mode,
        })
    }
}

/// Without Unix permission bits there is no way to tell who else can read the
/// file, so it is refused rather than assumed private.
#[cfg(not(unix))]
fn check_private(path: &Path, _metadata: &std::fs::Metadata) -> Result<(), TokensFileError> {
    Err(TokensFileError::PermissionsUnknown {
        path: path.to_path_buf(),
    })
}

/// Why a token file was refused. Never carries a line's content.
#[derive(Debug)]
pub enum TokensFileError {
    /// The file could not be opened or read.
    Unreadable {
        /// The configured path.
        path: PathBuf,
        /// The I/O failure.
        source: std::io::Error,
    },
    /// The path is a directory or a device, not a file.
    NotAFile {
        /// The configured path.
        path: PathBuf,
    },
    /// Group or others can read, write or execute the file.
    TooPermissive {
        /// The configured path.
        path: PathBuf,
        /// Its permission bits.
        mode: u32,
    },
    /// The platform has no permission bits to check.
    PermissionsUnknown {
        /// The configured path.
        path: PathBuf,
    },
    /// A line is not `<name> <scope> <sha256-hex>`.
    Malformed {
        /// One-based line number.
        line: usize,
        /// What is wrong with it, without quoting it.
        reason: &'static str,
    },
    /// No line declares a caller.
    Empty,
}

impl fmt::Display for TokensFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable { path, source } => {
                write!(f, "cannot read {}: {source}", path.display())
            }
            Self::NotAFile { path } => write!(f, "{} is not a regular file", path.display()),
            Self::TooPermissive { path, mode } => write!(
                f,
                "{} has mode {mode:04o}; it must not be accessible by group or others \
                 (chmod 600)",
                path.display()
            ),
            Self::PermissionsUnknown { path } => write!(
                f,
                "cannot check who may read {} on this platform",
                path.display()
            ),
            Self::Malformed { line, reason } => write!(f, "line {line}: {reason}"),
            Self::Empty => f.write_str("it declares no caller"),
        }
    }
}

impl std::error::Error for TokensFileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unreadable { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// How the router treats callers. Decided once, when the state is built.
#[derive(Debug)]
pub enum CallerPolicy {
    /// No token file is configured: every request passes, as it always did.
    Open,
    /// Every route but `GET /health` needs a token from this file.
    Required(CallerTokens),
    /// A token file is configured but was never loaded into this state. The
    /// router refuses everything but `GET /health` rather than serve open.
    Unloaded,
}

/// The loaded security settings, built from a [`Config`] at start-up and
/// installed with [`crate::AppState::with_security`].
#[derive(Debug, Default)]
pub struct Security {
    /// The caller tokens, when `LOOM_AUTH_TOKENS_FILE` is set.
    pub callers: Option<CallerTokens>,
    /// Origins allowed cross-origin while caller tokens are on.
    pub cors_origins: Vec<HeaderValue>,
    /// The decision signers, when `LOOM_ATTEST_SIGNERS` is set.
    #[cfg(feature = "attest")]
    pub attest_signers: Option<crate::routes::decision_event::SignerRoster>,
    /// The callers that may record an unsigned expiry, when
    /// `LOOM_ATTEST_EXPIRY_CALLERS` is set. Honoured only while caller tokens
    /// and the signer roster are both on.
    #[cfg(feature = "attest")]
    pub expiry_callers: Option<ExpiryCallers>,
    /// The keys that may have signed a case request, when
    /// `LOOM_ATTEST_REQUESTERS` is set.
    #[cfg(feature = "attest")]
    pub attest_requesters: Option<crate::routes::decision_event::SignerRoster>,
    /// `LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER` is `1`. Without effect while
    /// `LOOM_ATTEST_REQUESTERS` is set.
    #[cfg(feature = "attest")]
    pub insecure_dev_trust_any_requester: bool,
}

impl Security {
    /// Load everything the configuration asks for, or say why not.
    ///
    /// # Errors
    /// [`SecurityConfigError`] when a configured setting cannot be honoured.
    /// A setting that is present but unusable is never read as "off".
    pub fn load(config: &Config) -> Result<Self, SecurityConfigError> {
        let callers = config
            .auth_tokens_file
            .as_deref()
            .map(|path| CallerTokens::load(Path::new(path)))
            .transpose()
            .map_err(SecurityConfigError::TokensFile)?;
        let cors_origins = match (&callers, config.cors_origins.as_deref()) {
            (Some(_), Some(list)) => parse_origins(list)?,
            // Off: CORS stays permissive, and the list has nothing to restrict.
            _ => Vec::new(),
        };
        #[cfg(feature = "attest")]
        let expiry_callers = match config.attest_expiry_callers.as_deref() {
            None => None,
            Some(list) => {
                let parsed =
                    ExpiryCallers::parse(list).map_err(SecurityConfigError::ExpiryCallers)?;
                if let Some(tokens) = &callers {
                    parsed
                        .check_against(tokens)
                        .map_err(SecurityConfigError::ExpiryCallers)?;
                }
                Some(parsed)
            }
        };
        Ok(Self {
            callers,
            cors_origins,
            #[cfg(feature = "attest")]
            expiry_callers,
            #[cfg(feature = "attest")]
            attest_requesters: config
                .attest_requesters
                .as_deref()
                .map(crate::routes::decision_event::SignerRoster::parse)
                .transpose()
                .map_err(SecurityConfigError::AttestRequesters)?,
            #[cfg(feature = "attest")]
            insecure_dev_trust_any_requester: match config
                .insecure_dev_trust_any_requester
                .as_deref()
            {
                None | Some("0") => false,
                Some("1") => true,
                Some(_) => return Err(SecurityConfigError::TrustAnyRequester),
            },
            #[cfg(feature = "attest")]
            attest_signers: config
                .attest_signers
                .as_deref()
                .map(crate::routes::decision_event::SignerRoster::parse)
                .transpose()
                .map_err(SecurityConfigError::AttestSigners)?,
        })
    }
}

fn parse_origins(list: &str) -> Result<Vec<HeaderValue>, SecurityConfigError> {
    list.split(',')
        .map(str::trim)
        .filter(|origin| !origin.is_empty())
        .map(|origin| {
            let well_formed = (origin.starts_with("http://") || origin.starts_with("https://"))
                && !origin.contains('*');
            HeaderValue::from_str(origin)
                .ok()
                .filter(|_| well_formed)
                .ok_or_else(|| SecurityConfigError::CorsOrigin(origin.to_owned()))
        })
        .collect()
}

/// Why start-up refused the security configuration.
#[derive(Debug)]
pub enum SecurityConfigError {
    /// `LOOM_AUTH_TOKENS_FILE` names a file that was refused.
    TokensFile(TokensFileError),
    /// `LOOM_CORS_ORIGINS` holds something that is not a plain origin.
    CorsOrigin(String),
    /// `LOOM_ATTEST_SIGNERS` holds something that is not a public key.
    #[cfg(feature = "attest")]
    AttestSigners(crate::routes::decision_event::RosterError),
    /// `LOOM_ATTEST_EXPIRY_CALLERS` names nobody, or a caller the token file
    /// does not list with the `attest` scope.
    #[cfg(feature = "attest")]
    ExpiryCallers(ExpiryCallersError),
    /// `LOOM_ATTEST_REQUESTERS` holds something that is not a public key.
    #[cfg(feature = "attest")]
    AttestRequesters(crate::routes::decision_event::RosterError),
    /// `LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER` is neither `1` nor `0`.
    #[cfg(feature = "attest")]
    TrustAnyRequester,
}

impl fmt::Display for SecurityConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TokensFile(e) => write!(f, "LOOM_AUTH_TOKENS_FILE refused: {e}"),
            Self::CorsOrigin(origin) => write!(
                f,
                "LOOM_CORS_ORIGINS refused: {origin:?} is not an origin such as \
                 https://example.org (a wildcard is not allowed with caller tokens)"
            ),
            #[cfg(feature = "attest")]
            Self::AttestSigners(e) => write!(f, "LOOM_ATTEST_SIGNERS refused: {e}"),
            #[cfg(feature = "attest")]
            Self::ExpiryCallers(e) => write!(f, "LOOM_ATTEST_EXPIRY_CALLERS refused: {e}"),
            #[cfg(feature = "attest")]
            Self::AttestRequesters(e) => write!(f, "LOOM_ATTEST_REQUESTERS refused: {e}"),
            #[cfg(feature = "attest")]
            Self::TrustAnyRequester => f.write_str(
                "LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER refused: it is 1 (development only) or \
                 unset",
            ),
        }
    }
}

impl std::error::Error for SecurityConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::TokensFile(e) => Some(e),
            Self::CorsOrigin(_) => None,
            #[cfg(feature = "attest")]
            Self::AttestSigners(e) => Some(e),
            #[cfg(feature = "attest")]
            Self::ExpiryCallers(e) => Some(e),
            #[cfg(feature = "attest")]
            Self::AttestRequesters(e) => Some(e),
            #[cfg(feature = "attest")]
            Self::TrustAnyRequester => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SHA-256 of the token, lower-case hex: what an operator puts in the file.
    fn hash_of(token: &str) -> String {
        hex::encode(Sha256::digest(token.as_bytes()))
    }

    #[test]
    fn the_documented_hash_command_matches_what_is_compared() {
        // FIPS 180-2 one-block vector: SHA-256("abc"). The docs tell operators
        // to run `printf %s "$TOKEN" | sha256sum`; this is that, for "abc".
        let file = "probe read ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n";
        let tokens = CallerTokens::parse(file).expect("parses");
        let caller = tokens.identify("abc").expect("abc is the token");
        assert_eq!(caller.name, "probe");
        assert_eq!(caller.scope, Scope::Read);
    }

    #[test]
    fn comments_and_blank_lines_are_skipped_and_each_caller_is_found() {
        let file = format!(
            "# callers of the Loom\n\n  agentbox attest {}\n\tdashboard\tread\t{}  \n",
            hash_of("agentbox-token"),
            hash_of("dashboard-token").to_uppercase(),
        );
        let tokens = CallerTokens::parse(&file).expect("parses");
        assert_eq!(
            tokens.names().collect::<Vec<_>>(),
            ["agentbox", "dashboard"]
        );
        assert_eq!(
            tokens.identify("agentbox-token"),
            Some(Caller {
                name: "agentbox".to_owned(),
                scope: Scope::Attest
            })
        );
        assert_eq!(
            tokens.identify("dashboard-token").map(|c| c.scope),
            Some(Scope::Read)
        );
        assert_eq!(tokens.identify("someone-else"), None);
        assert_eq!(tokens.identify(""), None);
        // The hash itself is not a credential.
        assert_eq!(tokens.identify(&hash_of("agentbox-token")), None);
    }

    #[test]
    fn attest_implies_read_and_not_the_reverse() {
        assert!(Scope::Attest.allows(Scope::Read));
        assert!(Scope::Attest.allows(Scope::Attest));
        assert!(Scope::Read.allows(Scope::Read));
        assert!(!Scope::Read.allows(Scope::Attest));
    }

    #[test]
    fn malformed_files_are_refused_by_line_number() {
        let good = hash_of("t");
        for (file, line) in [
            ("agentbox attest\n".to_owned(), 1),
            (format!("agentbox attest {good} extra\n"), 1),
            (format!("# ok\nagentbox write {good}\n"), 2),
            (format!("agentbox attest {}\n", &good[..62]), 1),
            (format!("agentbox attest {}zz\n", &good[..62]), 1),
            (format!("agent/box attest {good}\n"), 1),
            (format!("a read {good}\na attest {}\n", hash_of("u")), 2),
            (format!("a read {good}\nb attest {good}\n"), 2),
        ] {
            match CallerTokens::parse(&file) {
                Err(TokensFileError::Malformed { line: got, .. }) => {
                    assert_eq!(got, line, "{file:?}");
                }
                other => panic!("{file:?} should be malformed, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_file_with_no_caller_is_refused() {
        for file in ["", "\n\n", "# nobody yet\n"] {
            assert!(
                matches!(CallerTokens::parse(file), Err(TokensFileError::Empty)),
                "{file:?}"
            );
        }
    }

    #[test]
    fn a_refusal_never_quotes_the_line() {
        // The likeliest mistake: the raw token pasted where its hash belongs.
        let raw_token = "s3cr3t-raw-token-pasted-by-mistake";
        let err = CallerTokens::parse(&format!("agentbox attest {raw_token}\n"))
            .expect_err("a raw token is not a hash");
        assert!(!err.to_string().contains(raw_token), "{err}");
        assert!(!format!("{err:?}").contains(raw_token), "{err:?}");
    }

    #[test]
    fn debug_shows_names_and_never_hashes() {
        let hash = hash_of("agentbox-token");
        let tokens = CallerTokens::parse(&format!("agentbox attest {hash}\n")).expect("parses");
        let shown = format!("{tokens:?}");
        assert!(shown.contains("agentbox"), "{shown}");
        assert!(!shown.contains(&hash), "{shown}");
        assert!(!shown.contains(&hash[..16]), "{shown}");
    }

    #[cfg(unix)]
    #[test]
    fn the_file_must_be_private_to_its_owner() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("tokens");
        std::fs::write(&path, format!("agentbox attest {}\n", hash_of("t"))).expect("write");

        for mode in [0o640, 0o604, 0o660, 0o644, 0o610] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("chmod");
            assert!(
                matches!(
                    CallerTokens::load(&path),
                    Err(TokensFileError::TooPermissive { .. })
                ),
                "mode {mode:o} must be refused"
            );
        }
        for mode in [0o600, 0o400] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("chmod");
            assert!(
                CallerTokens::load(&path).is_ok(),
                "mode {mode:o} is private"
            );
        }
    }

    #[test]
    fn a_missing_file_or_a_directory_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(matches!(
            CallerTokens::load(&dir.path().join("absent")),
            Err(TokensFileError::Unreadable { .. })
        ));
        assert!(CallerTokens::load(dir.path()).is_err());
    }

    #[cfg(feature = "attest")]
    #[test]
    fn expiry_callers_must_be_attest_callers_the_token_file_lists() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("tokens");
        std::fs::write(
            &path,
            format!(
                "gateway attest {}\ndashboard read {}\n",
                hash_of("g"),
                hash_of("d")
            ),
        )
        .expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        let config = |list: &str| Config {
            auth_tokens_file: Some(path.display().to_string()),
            attest_expiry_callers: Some(list.to_owned()),
            ..Config::default()
        };
        let loaded = Security::load(&config(" gateway ,gateway")).expect("gateway may");
        let names: Vec<&str> = loaded
            .expiry_callers
            .as_ref()
            .expect("set")
            .names()
            .collect();
        assert_eq!(names, ["gateway"]);
        for (list, want) in [
            (
                "dashboard",
                ExpiryCallersError::NotAttest("dashboard".into()),
            ),
            ("nobody", ExpiryCallersError::Unknown("nobody".into())),
            (" , ", ExpiryCallersError::Empty),
        ] {
            match Security::load(&config(list)) {
                Err(SecurityConfigError::ExpiryCallers(got)) => assert_eq!(got, want, "{list:?}"),
                other => panic!("{list:?}: {other:?}"),
            }
        }
        // Unset: nobody may, and nothing is loaded.
        let unset = Security::load(&Config {
            auth_tokens_file: Some(path.display().to_string()),
            ..Config::default()
        })
        .expect("loads");
        assert!(unset.expiry_callers.is_none());
    }

    #[test]
    fn origins_are_plain_and_never_a_wildcard() {
        let ok = parse_origins("https://forum.example.org, http://localhost:3000,").expect("ok");
        assert_eq!(ok.len(), 2);
        for bad in ["*", "https://*.example.org", "example.org", "https://a\nb"] {
            assert!(parse_origins(bad).is_err(), "{bad:?}");
        }
    }
}
