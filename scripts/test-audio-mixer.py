#!/usr/bin/env python3
"""Check both stream directions and channel independence on a private PulseAudio server.
Requires PipeWire, pipewire-pulse, WirePlumber, pacat, pactl and target/debug binaries.
"""
import json, os, pathlib, signal, socket, struct, subprocess as sp, tempfile, time, uuid

root = pathlib.Path(tempfile.mkdtemp(dir='/dev/shm',prefix='waft-mixer-'))
env = dict(os.environ)
for k in ('WAYLAND_DISPLAY','DISPLAY','WAFT_DAEMON_SOCKET','NIRI_SOCKET','PIPEWIRE_REMOTE'):
    env.pop(k,None)
for k in ('HOME','XDG_RUNTIME_DIR','XDG_CONFIG_HOME','XDG_DATA_HOME','XDG_STATE_HOME','XDG_CACHE_HOME','WAFT_DAEMON_DIR'):
    path=root/k; path.mkdir(mode=0o700); env[k]=str(path)
bin=pathlib.Path('target/debug').resolve();(root/'WAFT_DAEMON_DIR/waft-audio-daemon').symlink_to(bin/'waft-audio-daemon');env.update(PULSE_SERVER='unix:'+str(root/'XDG_RUNTIME_DIR/pulse/native'), WAFT_AUDIO_BACKEND='native',DBUS_SESSION_BUS_ADDRESS='unix:path='+str(root/'bus'))
procs=[]
def start(args, **kw):
    p=sp.Popen(args,env=env,start_new_session=True,**kw);procs.append(p);return p
def cmd(*args):return sp.check_output(args,env=env,text=True,timeout=8)
def wait(f):
    end=time.monotonic()+8
    while time.monotonic()<end:
        try:
            if r:=f():return r
        except (OSError,sp.SubprocessError,IndexError):pass
        time.sleep(.08)
    raise AssertionError(f)
def items(kind):return json.loads(cmd('pactl','-f','json','list',kind))
def frame(s,msg):
    b=json.dumps(msg).encode();s.sendall(struct.pack('>I',len(b))+b)
def recv(s):
    def read(n):
        b=b''
        while len(b)<n:
            v=s.recv(n-len(b));assert v;b+=v
        return b
    return json.loads(read(struct.unpack('>I',read(4))[0]))
try:
    start(['dbus-daemon','--session','--nofork','--address='+env['DBUS_SESSION_BUS_ADDRESS']]);wait(lambda:(root/'bus').exists())
    # Hold a subscription across cold startup, before either sound server exists.
    env['WAFT_AUDIO_BACKEND']='pactl'
    with (root/'waft.log').open('w') as log:start([bin/'waft','daemon'],stdout=log,stderr=log)
    path=root/'XDG_RUNTIME_DIR/waft/daemon.sock';wait(path.exists)
    s=socket.socket(socket.AF_UNIX);s.settimeout(8);s.connect(str(path));frame(s,dict(type='Hello',role='app',implementation='mixer-e2e',min_version=2,max_version=2,capabilities=[]));assert recv(s)['type']=='HelloAck';frame(s,dict(type='Subscribe',entity_type='audio-mixer'))
    wait(lambda:'plugin registered: audio' in (root/'waft.log').read_text()); assert not json.loads(cmd(bin/'waft','query','--json','audio-mixer'))
    wp=root/'XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d';wp.mkdir(parents=True);(wp/'90-isolation.conf').write_text('wireplumber.profiles = { main = { monitor.alsa = disabled monitor.bluez = disabled monitor.libcamera = disabled monitor.v4l2 = disabled } }')
    start(['pipewire']);wait(lambda:(root/'XDG_RUNTIME_DIR/pipewire-0').exists());start(['wireplumber']);pulse=start(['pipewire-pulse']);wait(lambda:(root/'XDG_RUNTIME_DIR/pulse/native').exists());
    for name in ['waft_a','waft_b']:cmd('pactl','load-module','module-null-sink','sink_name='+name,'channels=2');
    wait(lambda:len(items('sinks'))>=2)
    with open('/dev/zero','rb') as z: start(['pacat','--playback','--device=waft_a','--channels=2'],stdin=z)
    start(['pacat','--record','--device=waft_a.monitor','--channels=2'],stdout=sp.DEVNULL)
    tracks=wait(lambda:[v for v in json.loads(cmd(bin/'waft','query','--json','audio-mixer')) if v['data']['kind']=='source-output'])
    def act(id,name,**params):
        aid=str(uuid.uuid4());frame(s,dict(type='TriggerAction',urn=dict(raw='audio/audio-mixer/'+id),action=name,action_id=aid,params=params,timeout_ms=6000));
        while True:
            reply=recv(s)
            if reply.get('action_id')==aid:assert reply['type']=='ActionSuccess',reply;return
    for kind,plural,target,dest,name in [('sink-input','sink-inputs','sink','sinks','waft_b'),('source-output','source-outputs','source','sources','waft_b.monitor'),('sink','sinks','','',''),('source','sources','','','')]:
        track=items(plural)[0];id=f"{kind}-{track['index']}";right=track['volume']['front-right']['value'];act(id,'set-channel',channel='front-left',gain=26214);v=items(plural)[0]['volume'];assert abs(v['front-left']['value']-26214)<=1 and abs(v['front-right']['value']-right)<=1,v
        if target:
            num=next(v['index'] for v in items(dest) if v['name']==name);act(id,'move',destination=num);assert items(plural)[0][target]==num;act(id,'set-muted',muted=True);assert items(plural)[0]['mute'];act(id,'set-muted',muted=False);assert not items(plural)[0]['mute']
        print(kind,'verified',flush=True)
    obj=items('sink-inputs')[0]; urn='audio/audio-mixer/sink-input-'+str(obj['index']);ids=set()
    for ch,gain in [('front-left',18000),('front-right',32000)]:
        aid=str(uuid.uuid4());ids.add(aid);frame(s,dict(type='TriggerAction',urn=dict(raw=urn),action='set-channel',action_id=aid,params=dict(channel=ch,gain=gain),timeout_ms=6000))
    while ids:
        msg=recv(s)
        if msg.get('action_id') in ids:assert msg['type']=='ActionSuccess',msg;ids.remove(msg['action_id'])
    vol=items('sink-inputs')[0]['volume'];assert [vol[c]['value'] for c in ('front-left','front-right')]==[18000,32000]
    print('overlapping channel writes preserved',flush=True)
    def event(pred):
        until=time.monotonic()+12
        while time.monotonic()<until:
            msg=recv(s)
            if pred(msg):return msg
        raise AssertionError('missing mixer subscription event')
    cap=start(['pacat','--record','--client-name=LateCapture','--device=waft_b.monitor'],stdout=sp.DEVNULL)
    new=event(lambda m:m['type']=='EntityUpdated' and m.get('data',{}).get('name')=='LateCapture');uid=new['urn'];idx=uid['raw'].rsplit('-',1)[1]
    cmd('pactl','set-source-output-mute',idx,'1');event(lambda m:m['type']=='EntityUpdated' and m.get('urn')==uid and m['data']['muted'])
    cap.terminate();cap.wait();event(lambda m:m['type']=='EntityRemoved' and m.get('urn')==uid)
    pulse.terminate();pulse.wait();event(lambda m:m['type']=='EntityRemoved' and m.get('urn')=={'raw':urn});start(['pipewire-pulse']);event(lambda m:m['type']=='EntityUpdated' and m.get('data',{}).get('kind')=='sink');print('subscribe, external change, removal and Pulse restart verified',flush=True)
finally:
    for p in reversed(procs):
        if p.poll() is None:
            os.killpg(p.pid,signal.SIGTERM)
            try:p.wait(2)
            except sp.TimeoutExpired:os.killpg(p.pid,signal.SIGKILL);p.wait()
