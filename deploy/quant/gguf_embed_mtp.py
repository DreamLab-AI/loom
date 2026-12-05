"""Embed an MTP sidecar (blk.<n>.*) into a main GGUF, the way unsloth ships Qwen4:
block_count+1, nextn_predict_layers=1, per-layer arrays taken from the sidecar. The
sidecar's own token_embd/output are dropped (the main file's are shared). Raw byte copy:
no dependencies, no requantization.
usage: gguf_embed_mtp.py main.gguf mtp.gguf out.gguf"""
import struct, sys, shutil
SIZES={0:1,1:1,2:2,3:2,4:4,5:4,6:4,7:1,10:8,11:8,12:8}
class G:
    def __init__(s, path):
        s.f=open(path,'rb'); f=s.f
        magic,s.ver,s.nt,s.nkv=struct.unpack('<4sIQQ',f.read(24)); assert magic==b'GGUF'
        s.kv=[]  # (key, type, raw value bytes)
        for _ in range(s.nkv):
            k=s.rs(); (t,)=struct.unpack('<I',f.read(4)); st=f.tell(); s.skip(t); en=f.tell()
            f.seek(st); s.kv.append((k,t,f.read(en-st)))
        s.align=32
        for k,t,raw in s.kv:
            if k=='general.alignment': s.align=struct.unpack('<I',raw)[0]
        s.ti=[]  # name, dims, type, offset
        for _ in range(s.nt):
            n=s.rs(); (nd,)=struct.unpack('<I',f.read(4)); dims=struct.unpack('<'+'Q'*nd,f.read(8*nd))
            ty,off=struct.unpack('<IQ',f.read(12)); s.ti.append([n,dims,ty,off])
        p=f.tell(); s.data=p+(-p)%s.align
        import os; end=os.path.getsize(path)
        offs=sorted(set(t[3] for t in s.ti))+[end-s.data]
        nxt={o:offs[i+1] for i,o in enumerate(offs[:-1])}
        for t in s.ti: t.append(nxt[t[3]]-t[3])  # padded size
        assert sum(t[4] for t in s.ti)<=end-s.data
    def rs(s):
        (n,)=struct.unpack('<Q',s.f.read(8)); return s.f.read(n).decode()
    def skip(s,t):
        f=s.f
        if t==8: (n,)=struct.unpack('<Q',f.read(8)); f.seek(n,1)
        elif t==9:
            at,n=struct.unpack('<IQ',f.read(12))
            for _ in range(n): s.skip(at)
        else: f.seek(SIZES[t],1)
def ws(b,x): x=x.encode(); b+=struct.pack('<Q',len(x))+x
main,mtp,out=G(sys.argv[1]),G(sys.argv[2]),sys.argv[3]
mkv={k:(t,r) for k,t,r in mtp.kv}
arch=[r for k,t,r in main.kv if k=='general.architecture'][0][8:].decode()
nb=struct.unpack('<I',[r for k,t,r in main.kv if k==f'{arch}.block_count'][0])[0]
pre=f'blk.{nb}.'
add=[t for t in mtp.ti if t[0].startswith(pre)]
assert add and not any(t[0].startswith(pre) for t in main.ti)
kvs=[]
for k,t,r in main.kv:
    if k==f'{arch}.block_count':
        kvs.append((k,t,struct.pack('<I',nb+1))); kvs.append((f'{arch}.nextn_predict_layers',4,struct.pack('<I',1)))
    elif t==9 and k in mkv and k.startswith(arch+'.'):
        n_main=struct.unpack('<Q',r[4:12])[0]; n_mtp=struct.unpack('<Q',mkv[k][1][4:12])[0]
        kvs.append((k,t,mkv[k][1] if (n_main==nb and n_mtp==nb+1) else r))
    else: kvs.append((k,t,r))
tis=[(n,d,ty,main,off,sz) for n,d,ty,off,sz in main.ti]+[(n,d,ty,mtp,off,sz) for n,d,ty,off,sz in add]
A=main.align
hdr=bytearray(struct.pack('<4sIQQ',b'GGUF',3,len(tis),len(kvs)))
for k,t,r in kvs: ws(hdr,k); hdr+=struct.pack('<I',t)+r
o=0; plan=[]
for n,d,ty,src,off,sz in tis:
    ws(hdr,n); hdr+=struct.pack('<I',len(d))+struct.pack('<'+'Q'*len(d),*d)+struct.pack('<IQ',ty,o)
    plan.append((src,off,sz,o)); o+=sz+(-sz)%A
hdr+=b'\0'*((-len(hdr))%A)
import os
need=len(hdr)+o; free=shutil.disk_usage(os.path.dirname(os.path.abspath(out))).free
assert need < free-20e9, f'need {need/1e9:.1f} GB, free {free/1e9:.1f} GB'
print('writing',need/1e9,'GB')
with open(out,'wb') as w:
    w.write(hdr); base=w.tell()
    for src,off,sz,no in plan:
        w.seek(base+no); src.f.seek(src.data+off)
        left=sz
        while left:
            b=src.f.read(min(left,1<<26)); w.write(b); left-=len(b)
    w.truncate(base+o)
print('added',len(add),'tensors; block_count',nb,'->',nb+1)
