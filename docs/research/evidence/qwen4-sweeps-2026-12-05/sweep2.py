"""Config sweep for loom-model. Each config = env overrides layered on base + profile.
usage: sweep2.py <profile> <configs.json> <out.jsonl> [--restore NAME]
configs.json: [{"name": "...", "env": {"CTX_SIZE": "409600", ...}, "long": [10000, 100000]}, ...]
Decode: deployed sampling, thinking off, 700 tokens, median of 3 (prose, technical).
All speeds come from llama-server timings, so queueing behind other clients does not count.
"""
import os, json, statistics, subprocess, sys, time, urllib.request

DEPLOY = os.path.join(os.path.dirname(os.path.abspath(__file__)), '../../../../deploy')
URL = 'http://127.0.0.1:8085'
OVR = '/tmp/loom-sweep-override.yml'
profile, cfg_path, out_path = sys.argv[1:4]
restore = sys.argv[sys.argv.index('--restore') + 1] if '--restore' in sys.argv else None
configs = json.load(open(cfg_path))

PROMPTS = {
    'prose': 'Write a 600-word short story about a lighthouse keeper who finds a message in a bottle.',
    'technical': 'Write a Python implementation of a thread-safe LRU cache with TTL expiry, '
                 'with docstrings and unit tests.',
}
FILLER = ('The quarterly report described supply chain adjustments, regional sales figures, '
          'staffing changes and the outlook for the next fiscal year in considerable detail. ')


def sh(*a):
    return subprocess.run(a, capture_output=True, text=True)


def write_override(env):
    lines = ['name: loom-model', 'services:', '  model:', '    environment:']
    lines += [f'      {k}: {json.dumps(str(v))}' for k, v in env.items()]
    open(OVR, 'w').write('\n'.join(lines) + '\n')


def wait_idle(limit=180):
    """Give in-flight requests from other clients up to `limit` s to finish before a recreate."""
    t0 = time.time()
    while time.time() - t0 < limit:
        try:
            with urllib.request.urlopen(URL + '/slots', timeout=5) as r:
                if not any(x.get('is_processing') for x in json.load(r)):
                    return
        except Exception:
            return
        time.sleep(3)


def up(env):
    wait_idle()
    write_override(env)
    r = sh('docker', 'compose', '-f', f'{DEPLOY}/compose.model-vision.yml',
           '-f', f'{DEPLOY}/compose.model-{profile}.yml', '-f', OVR,
           'up', '-d', '--force-recreate', 'model')
    if r.returncode:
        return f'compose failed: {r.stderr[-300:]}'
    t0 = time.time()
    while time.time() - t0 < 1200:
        try:
            with urllib.request.urlopen(URL + '/health', timeout=5) as h:
                if h.status == 200:
                    return None
        except Exception:
            pass
        rc = sh('docker', 'inspect', 'loom-model', '--format', '{{.RestartCount}}').stdout.strip()
        if rc and int(rc) > 0:
            log = sh('docker', 'logs', '--tail', '40', 'loom-model').stderr
            errs = [l for l in log.splitlines() if ' E ' in l or 'error' in l.lower()]
            return 'load failed: ' + ' | '.join(errs[-4:])[:600]
        time.sleep(3)
    return 'timeout waiting for health'


def chat(content, max_tokens, cache=False):
    body = {'messages': [{'role': 'user', 'content': content}], 'max_tokens': max_tokens,
            'temperature': 1.0, 'top_p': 0.95, 'top_k': 20, 'cache_prompt': cache,
            'chat_template_kwargs': {'enable_thinking': False}}
    req = urllib.request.Request(URL + '/v1/chat/completions', json.dumps(body).encode(),
                                 {'Content-Type': 'application/json'})
    with urllib.request.urlopen(req, timeout=3600) as r:
        return json.load(r)['timings']


def gpu_mem():
    out = sh('nvidia-smi', '--query-gpu=memory.used', '--format=csv,noheader,nounits').stdout
    return [int(x) for x in out.split()]


def bench(cfg):
    res = {}
    chat('Say hello.', 16)  # warm-up (first request after load pays one-off costs)
    for name, p in PROMPTS.items():
        tps, acc = [], []
        for _ in range(3):
            t = chat(p, 700)
            tps.append(t['predicted_per_second'])
            if t.get('draft_n'):
                acc.append(t['draft_n_accepted'] / t['draft_n'])
        res[name] = round(statistics.median(tps), 1)
        if acc:
            res[name + '_acc'] = round(statistics.median(acc), 3)
    for n in cfg.get('long', [10000, 100000]):
        t = chat(FILLER * (n // 28 + 1) + '\n\nSummarise the above in one sentence.', 64)
        res[f'pp{n // 1000}k'] = round(t['prompt_per_second'], 1)
        res[f'tg_after_{n // 1000}k'] = round(t['predicted_per_second'], 1)
    for n in cfg.get('depth', []):
        # Decode AT depth: fill the cache with an n-token prompt, then reuse it and time 256 tokens.
        text = FILLER * (n // 28 + 1) + '\n\nWrite a long, detailed essay expanding on the above.'
        chat(text, 1, cache=True)
        t = chat(text, 256, cache=True)
        res[f'decode_at_{n // 1000}k'] = round(t['predicted_per_second'], 1)
        res[f'decode_at_{n // 1000}k_cached_prompt'] = t['prompt_n']
    return res


with open(out_path, 'a') as out:
    for cfg in configs:
        rec = {'name': cfg['name'], 'env': cfg['env'], 'time': time.strftime('%H:%M:%S')}
        err = up(cfg['env'])
        if err:
            rec['error'] = err
        else:
            rec['gpu_mib'] = gpu_mem()
            try:
                rec.update(bench(cfg))
            except Exception as e:
                rec['error'] = f'bench failed: {e}'
        print(json.dumps(rec), flush=True)
        out.write(json.dumps(rec) + '\n'); out.flush()

if restore:
    env = next(c['env'] for c in configs if c['name'] == restore)
    print('restore', restore, up(env) or 'ok', flush=True)
