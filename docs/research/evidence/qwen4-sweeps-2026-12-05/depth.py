import json, sys, urllib.request
FILLER=('The quarterly report described supply chain adjustments, regional sales figures, '
        'staffing changes and the outlook for the next fiscal year in considerable detail. ')
def chat(c,m,cache):
    body={'messages':[{'role':'user','content':c}],'max_tokens':m,'cache_prompt':cache,'temperature':1.0,'top_p':0.95,'top_k':20,'chat_template_kwargs':{'enable_thinking':False}}
    r=urllib.request.urlopen(urllib.request.Request('http://127.0.0.1:8085/v1/chat/completions',json.dumps(body).encode(),{'Content-Type':'application/json'}),timeout=1800)
    return json.load(r)['timings']
for n in map(int, sys.argv[1:]):
    text=FILLER*(n//28+1)+'\n\nWrite a long, detailed essay expanding on the above.'
    try:
        a=chat(text,1,True); t=chat(text,256,True); print(n, 'prompt', a['prompt_n'], 'pp', round(a['prompt_per_second']), 'decode', round(t['predicted_per_second'],1), flush=True)
    except Exception as e: print(n,'FAILED',e, flush=True)
