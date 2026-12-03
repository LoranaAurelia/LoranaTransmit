"""Assemble public Linux and web release archives from a strict file list."""
import argparse
import hashlib
import io
import json
from pathlib import Path
import tarfile
import zipfile
from deploy import ROOT, WEB_FILES

VERSION = '0.7.0'

def archive(path, prefix, files):
    with tarfile.open(path,'x:gz',compresslevel=6) as out:
        for name, data, mode in files:
            entry=tarfile.TarInfo(prefix+'/'+name)
            entry.size=len(data)
            entry.mode=mode
            out.addfile(entry,io.BytesIO(data))

def public_mod(path):
    data=path.read_bytes()
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        meta=json.loads(z.read('fabric.mod.json'))
        assert meta['id']=='loranatransmit' and meta['version']==VERSION
        assert len(meta['jars'])==6 and z.testzip() is None
        for name in z.namelist():
            if name.startswith(('trust/','native/')) or name.endswith(('.key','.pem','.properties')):
                raise ValueError('Unexpected private or native resource '+name)
    return data

def sums(dest):
    with (dest/'SHA256SUMS').open('x',encoding='utf8',newline='\n') as file:
        for p in sorted(dest.iterdir()):
            if p.is_file() and p.name!='SHA256SUMS':
                print(hashlib.sha256(p.read_bytes()).hexdigest(),p.name,sep='  ',file=file)

def build(dest,binaries,jar,sources):
    dest.mkdir(parents=True,exist_ok=False)
    (dest/'LoranaTransmit.jar').write_bytes(public_mod(jar))
    web=[(name,(ROOT/'web'/name).read_bytes(),0o644) for name in WEB_FILES]
    web.extend(('test/'+p.name,p.read_bytes(),0o644) for p in sorted((ROOT/'web/test').glob('*.mjs')))
    archive(dest/'LoranaTransmit-web.tar.gz','web',web)
    linux=[('web/'+n,data,mode) for n,data,mode in web]
    for name in ['README.md','README.zh-CN.md','docs/dashboard.png','deploy.py','examples/relay.toml',
                 'examples/exit.toml','examples/relay.json','examples/exit.json','examples/monitor.py','examples/servers.properties']:
        linux.append((name,(ROOT/name).read_bytes(),0o644))
    for name in ('hyp-init','hyp-relay','hyp-exit'):
        data=(binaries/name).read_bytes()
        if data[:4]!=b'\x7fELF' or data[18:20]!=b'\x3e\x00':raise ValueError('Expected Linux x64 binary')
        linux.append(('bin/'+name,data,0o755))
    archive(dest/'LoranaTransmit-linux-x64.tar.gz','LoranaTransmit',linux)
    if sources:
        with zipfile.ZipFile(dest/'third-party-sources.zip','x',zipfile.ZIP_DEFLATED) as z:
            for name in ['agent15-4.0','flupke-0.9.6','kwik-0.12.4','qpack-2.1','hkdf-2.0.0','io.whitfin.siphash-2.0.1']:
                p=sources/(name+'-sources.jar')
                if not zipfile.is_zipfile(p):raise ValueError('Invalid source archive')
                z.write(p,p.name)
            for p in (ROOT/'fabric/src/main/resources/META-INF/loranatransmit').glob('*.txt'):z.write(p,p.name)
    sums(dest)

if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('out',type=Path)
    parser.add_argument('--bin',type=Path,default=ROOT/'target/x86_64-unknown-linux-musl/release')
    parser.add_argument('--jar',type=Path,default=ROOT/f'fabric/build/public-client/26.1/libs/LoranaTransmit-{VERSION}.jar')
    parser.add_argument('--sources',type=Path)
    args=parser.parse_args()
    build(args.out,args.bin,args.jar,args.sources)
