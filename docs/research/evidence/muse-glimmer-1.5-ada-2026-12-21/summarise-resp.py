import sys, json
lab, path = sys.argv[1], sys.argv[2]
raw = open(path).read()
try:
    d = json.loads(raw)
except Exception:
    print(lab, "BAD RESPONSE", raw[:300]); sys.exit()
if "error" in d:
    print(lab, "ERROR", d["error"]); sys.exit()
t = d.get("timings", {}); m = d["choices"][0]["message"]
print(f"[{lab}] gen {t.get('predicted_n')} tok @ {t.get('predicted_per_second', 0):.1f} tok/s"
      f" | prompt {t.get('prompt_n')} @ {t.get('prompt_per_second', 0):.0f} tok/s"
      f" | draft acc {t.get('draft_n_accepted', '-')}/{t.get('draft_n', '-')}"
      f" | reasoning {len(m.get('reasoning_content') or '')} chars"
      f" | finish {d['choices'][0].get('finish_reason')}")
if m.get("tool_calls"):
    print("   tool_calls:", json.dumps(m["tool_calls"])[:300])
print("   content:", (m.get("content") or "").replace("\n", " ")[:300])
