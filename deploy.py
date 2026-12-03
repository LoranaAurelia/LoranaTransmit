#!/usr/bin/env python3
"""Generate isolated role directories from public templates. Never modify live files."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parent
WEB_FILES = ['server.mjs','probe.mjs','receiver.mjs','history.mjs','package.json','package-lock.json',
             'nodes.example.json','nodes.push.example.json','README.md','public/index.html','public/style.css','public/app.js','public/landscape.js']


def write(path, value, mode=0o600):
    path.parent.mkdir(parents=True, exist_ok=True)
    data = value if isinstance(value, bytes) else value.encode('utf8')
    with path.open('xb') as f:
        f.write(data)
    path.chmod(mode)


def save(path, obj):
    write(path, json.dumps(obj, ensure_ascii=False, indent=2) + '\n')


def web_files(dest):
    for name in WEB_FILES:
        write(dest/name, (ROOT/'web'/name).read_bytes(), 0o644)


def binary(name):
    return BIN / ('hyp-' + name + ('.exe' if os.name == 'nt' else ''))


def identity(folder, dns):
    with tempfile.TemporaryDirectory(prefix='lt-init-') as temp:
        source = Path(temp)/'identity'
        subprocess.run([binary('init'),source,dns],check=True)
        for file in ('server.pem','server.key'):
            write(folder/file,(source/file).read_bytes())
        return tomllib.loads((source/'keys.toml').read_text())['monitor_key']


def role(folder, name):
    exe = binary(name)
    write(folder/exe.name, exe.read_bytes(), 0o700)
    write(folder/'start.sh', '#!/bin/sh\nset -eu\ncd "$(dirname "$0")"\nexec ./hyp-'+name+' '+name+'.json\n',0o700)


def template(name):
    return tomllib.loads((ROOT/'examples'/(name+'.toml')).read_text(encoding='utf8'))


def relay_config(args, monitor, node_key, report_key):
    cfg = template('relay')
    cfg.update(name='LoranaTransmit_'+args.region,monitor_key=monitor)
    cfg['exit'].update(address=args.exit_address,name=args.exit_name,key=node_key)
    carriers = [v.strip() for v in args.carrier.split(',') if v.strip()]
    network = ' / '.join(carriers)+'优化'
    line = 'Lorana Transmit - Hypixel · '+args.region
    cfg['motd'].update(environments=carriers,
        summary=args.region+'入口，'+network+'，经 '+args.route+' 前往落地。晚高峰请结合实际延迟和波动选线。',
        sample_header=[args.region+' · '+network+' · '+args.route,'更多线路  '+args.site,'本中转在线玩家'],
        markup='<gradient colors="#ffadd8,#bfabff,#83e9df"><b>Lorana Transmit</b></gradient> - <color=#ffcf80>Hypixel</color> · '+args.region+
               '<br><color=#88e6d1>'+network+'</color> · '+args.route+' · 落地 <color=#ffcf80>{exit}</color>',
        offline_markup='<b>'+line+'</b><br>线路暂不可用 · '+args.site)
    cfg['report']=dict(id=args.id,address=args.report_address,server_name=args.report_name,
                       ca='status-public.pem',key=report_key,join=args.join,region=args.region,route=args.route,category='Hypixel')
    return cfg


def site_config(ident,report_key):
    return dict(listen=dict(host='127.0.0.1',port=3080),intervalSeconds=15,download='github',nodes=[],
                reporting=dict(host='0.0.0.0',port=31043,cert='private/server.pem',key='private/server.key',
                               credentials={ident:hashlib.sha256(report_key.encode()).hexdigest()}))


def main():
    global BIN
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('action',choices=['init','add'])
    p.add_argument('out',type=Path,help='New directory only')
    p.add_argument('--bin',type=Path,default=ROOT/'bin')
    p.add_argument('--id',default='jp4')
    p.add_argument('--join',default='jp.example.org:31042')
    p.add_argument('--region',default='日本')
    p.add_argument('--carrier',default='移动',help='Comma-separated carrier labels')
    p.add_argument('--route',default='Lumen/IIJ')
    p.add_argument('--site',default='hyp-magic.xuetao.host')
    p.add_argument('--exit-address',default='chicago.xuetao.host:31042')
    p.add_argument('--report-address',default='hyp-magic.xuetao.host:31043')
    p.add_argument('--exit-name',default='exit.lt.internal')
    p.add_argument('--report-name',default='status.lt.internal')
    p.add_argument('--exit-public',type=Path)
    p.add_argument('--status-public',type=Path)
    args=p.parse_args()
    BIN=args.bin.resolve()
    if not re.fullmatch('[A-Za-z0-9_-]{1,48}',args.id):p.error('invalid id')
    if not re.fullmatch(r'[A-Za-z0-9.\-_:\[\]]{1,255}',args.join):p.error('invalid join address')
    for value in [args.region,args.carrier,args.route,args.site]:
        if not value.strip() or any(c in value for c in '<>{}\r\n') or len(value)>72:p.error('invalid display label')
    if args.action=='add' and not (args.exit_public and args.status_public):p.error('add requires both public certificates')
    if not all(binary(n).is_file() for n in ['init','relay','exit']):p.error('missing binaries, set --bin')
    os.umask(0o077)
    dest=args.out.resolve()
    dest.mkdir(mode=0o700,parents=True,exist_ok=False)
    write(dest/'.gitignore','*\n')
    relay=dest/'relay'
    node_key,report_key=secrets.token_hex(32),secrets.token_hex(32)
    cfg=relay_config(args,identity(relay,'relay.lt.internal'),node_key,report_key)
    role(relay,'relay')
    save(relay/'relay.json',cfg)
    keys={cfg['name']+'_'+args.id:node_key}
    site=site_config(args.id,report_key)
    if args.action=='init':
        landing,web=dest/'exit',dest/'web'
        exit_cfg=template('exit')
        exit_cfg.update(monitor_key=identity(landing,args.exit_name),node_keys=keys)
        role(landing,'exit')
        save(landing/'exit.json',exit_cfg)
        web_files(web)
        identity(web/'private',args.report_name)
        save(web/'nodes.json',site)
        exit_ca,status_ca=landing/'server.pem',web/'private/server.pem'
    else:
        exit_ca,status_ca=args.exit_public,args.status_public
        save(dest/'merge-into-exit.json',{'node_keys':keys})
        save(dest/'merge-into-site.json',{'reporting':{'credentials':site['reporting']['credentials']}})
        print('Merge the two entries into the existing maps. Keep all other keys.')
    for src,name in [(exit_ca,'exit-public.pem'),(status_ca,'status-public.pem')]:
        data=src.read_bytes()
        if b'PRIVATE KEY' in data or b'BEGIN CERTIFICATE' not in data:raise ValueError('expected public certificate only')
        write(relay/name,data)
    host=args.join.split(']')[0].lstrip('[') if args.join.startswith('[') else args.join.split(':')[0]
    host=host.lower().replace(':','\\:')
    write(dest/'private-client-option/relay-public.pem',(relay/'server.pem').read_bytes())
    write(dest/'private-client-option/servers.properties',host+'.name=relay.lt.internal\n'+host+'.cert=relay-public.pem\n')
    print('Created',dest)
    print('For zero-config public clients install a trusted full chain and matching key on the relay.')
    print('Distribute only the public mod. Keep role directories and merge files private.')


if __name__=='__main__':
    main()
