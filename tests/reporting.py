"""Local production-kit test. No public servers, accounts or production credentials."""
import asyncio as aio
import hashlib
import json
import os
from pathlib import Path
import sys
import urllib.request
import loopback as lab

ROOT=Path(__file__).resolve().parents[1]
KIT=lab.ROOT/'deploy'

def save(path,obj):
    path.write_text(json.dumps(obj),encoding='utf8')

async def start(*args,cwd):
    p=await aio.create_subprocess_exec(*map(str,args),cwd=cwd,stdout=aio.subprocess.PIPE)
    lab.processes.append(p)
    return p

async def generate(*args):
    p=await start(sys.executable,'-B',ROOT/'deploy.py',*args,'--bin',lab.BIN,cwd=ROOT)
    assert await p.wait()==0

async def main():
    await generate('init',KIT,'--join','play.example.org:31042')
    await generate('add',lab.ROOT/'second','--id','jp5','--exit-public',KIT/'exit/server.pem',
                   '--status-public',KIT/'web/private/server.pem')
    exit_port,relay_port,report_port,http_port=[lab.free_port() for _ in range(4)]
    backend=await aio.start_server(lab.target,lab.HOST,0)
    landing=KIT/'exit/exit.json'
    relay=KIT/'relay/relay.json'
    site=KIT/'web/nodes.json'
    read=lambda p:json.loads(p.read_text(encoding='utf8'))
    e,r,s=map(read,(landing,relay,site))
    assert e['target']['host']=='mc.hypixel.net' and r['exit']['address']=='chicago.xuetao.host:31042'
    assert r['max_players']==e['max_players']==1002
    assert read(lab.ROOT/'second/merge-into-exit.json')['node_keys']!=e['node_keys']
    e.update(listen=f'127.0.0.1:{exit_port}',target=dict(host=lab.HOST,port=backend.sockets[0].getsockname()[1]))
    r.update(listen=f'127.0.0.1:{relay_port}')
    r['exit']['address']=e['listen']
    r['report']['address']=f'127.0.0.1:{report_port}'
    s['listen']['port']=http_port
    s['reporting'].update(host=lab.HOST,port=report_port)
    save(landing,e);save(relay,r);save(site,s)
    url=f'http://127.0.0.1:{http_port}'
    def fetch():
        with urllib.request.urlopen(url+'/api/nodes',timeout=3) as res:return json.load(res)
    async def wait_for(predicate,seconds=34):
        for _ in range(seconds*4):
            try: data=await aio.to_thread(fetch)
            except OSError: data=None
            if data is not None and predicate(data):return data
            await aio.sleep(.25)
        raise AssertionError('status transition timed out')
    async def web():
        return await start(os.environ.get('NODE','node'),'server.mjs',cwd=site.parent)
    server=await web()
    for role,path in [('exit',landing),('relay',relay)]:
        p=await start(path.parent/('hyp-'+role),path.name,cwd=path.parent)
        assert b'listening' in await aio.wait_for(p.stdout.readline(),6)
    data=await wait_for(lambda d:d['nodes'] and d['nodes'][0]['health']=='ready')
    n=data['nodes'][0]
    assert n['category']=='Hypixel'
    assert n['address']==r['report']['join'] and n['route']=='Lumen/IIJ' and n['meta']['environments']==['移动']
    for secret in [r['monitor_key'],r['exit']['key'],r['report']['key'],s['reporting']['credentials']['jp4']]:
        assert secret not in json.dumps(data)
    print('PASS generated kit, authenticated outbound registration and public metadata',flush=True)
    import http.client
    conn=http.client.HTTPConnection(lab.HOST,http_port,timeout=4)
    conn.request('GET','/download/mod')
    response=conn.getresponse()
    assert response.status==302 and response.getheader('Location')=='https://github.com/LoranaAurelia/LoranaTransmit/releases/latest/download/LoranaTransmit.jar'
    response.read()
    for private_path in ['/nodes.json','/private/server.key','/private/status.sqlite']:
        conn.request('GET',private_path)
        response=conn.getresponse()
        assert response.status==404
        response.read()
    conn.close()
    import io,zipfile
    fixture=io.BytesIO()
    with zipfile.ZipFile(fixture,'w') as archive: archive.writestr('fabric.mod.json','{}')
    jar=site.parent/'downloads/LoranaTransmit.jar'
    jar.parent.mkdir(exist_ok=True)
    jar.write_bytes(fixture.getvalue())
    s['download']='local'
    save(site,s)
    await wait_for(lambda d:d.get('downloadSha256')==hashlib.sha256(fixture.getvalue()).hexdigest())
    with urllib.request.urlopen(url+'/download/mod',timeout=4) as response:assert response.read()==fixture.getvalue()
    print('PASS GitHub and local downloads, checksum and private file separation',flush=True)
    reader,writer=await aio.open_connection(lab.HOST,relay_port)
    writer.write(lab.handshake(2)+lab.frame(b'\0\x05Alice'+bytes(16)))
    await lab.exchange(reader,writer,4096)
    await aio.sleep(1.1)
    motd=await lab.status(relay_port)
    names=[x['name'] for x in motd['players']['sample']]
    assert 'Alice' in names and any('hyp-magic.xuetao.host' in x for x in names)
    assert motd['players']['max']==1002
    writer.close()
    await wait_for(lambda d:d['nodes'][0]['stats'] and d['nodes'][0]['stats']['observed']>0)
    server.terminate();await server.wait()
    server=await web()
    await wait_for(lambda d:d['nodes'] and d['nodes'][0]['stats']['observed']>0)
    print('PASS player sample, notes, 1002 slots and persistent history',flush=True)
    original=s['reporting']['credentials']
    s['reporting']['credentials']={'jp4':hashlib.sha256(b'wrong credential').hexdigest()}
    save(site,s)
    before=(await aio.to_thread(fetch))['nodes'][0]['checked']
    await aio.sleep(4)
    r['report']['region']='Reloaded'
    save(relay,r)
    await aio.sleep(5)
    assert (await aio.to_thread(fetch))['nodes'][0]['checked']==before
    s['reporting']['credentials']=original
    save(site,s)
    await wait_for(lambda d:d['nodes'] and d['nodes'][0]['region']=='Reloaded')
    s['reporting']['credentials']={}
    save(site,s)
    await wait_for(lambda d:not d['nodes'])
    print('PASS credential rejection, reconnect, metadata reload and revocation',flush=True)
    backend.close()

async def run():
    try:await aio.wait_for(main(),110)
    finally:
        for p in lab.processes:
            if p.returncode is None:p.terminate();await p.wait()
if __name__=='__main__':aio.run(run())
