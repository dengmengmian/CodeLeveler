#!/usr/bin/env python3
import os,sys,json,time,subprocess,socket,secrets,threading,queue,http.client,urllib.request,urllib.error,tempfile,shutil,signal,re,datetime
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from harness import BIN,env_for,binary_identity

TERMINAL=['turn_completed','turn_answered','turn_failed','turn_cancelled','turn_interrupted','turn_incomplete','turn_blocked']

def free_port():
    s=socket.socket(); s.bind(('127.0.0.1',0)); p=s.getsockname()[1]; s.close(); return p

class SSEStream:
    def __init__(self,host,port,path,token,label='sse'):
        self.host=host; self.port=port; self.path=path; self.token=token; self.label=label
        self.conn=http.client.HTTPConnection(host,port,timeout=30)
        self.conn.request('GET',path,headers={'Authorization':f'Bearer {token}','Accept':'text/event-stream'})
        self.resp=self.conn.getresponse()
        self.status=self.resp.status
        self.events=[]; self.queue=queue.Queue(); self.lock=threading.Lock(); self.closed=False; self.error=None
        self.thread=threading.Thread(target=self._read,daemon=True); self.thread.start()
    def _read(self):
        buf=[]
        try:
            while not self.closed:
                line=self.resp.readline()
                if not line:
                    break
                line=line.decode('utf-8','replace').rstrip('\r\n')
                if line=='':
                    if buf:
                        block='\n'.join(buf); buf=[]
                        ev=self._parse_block(block)
                        if ev:
                            with self.lock: self.events.append(ev)
                            self.queue.put(ev)
                    continue
                buf.append(line)
        except Exception as e:
            self.error=repr(e)
    @staticmethod
    def _parse_block(block):
        event=''; data=[]; rid=None
        for line in block.splitlines():
            if line.startswith(':'): continue
            if line.startswith('event:'): event=line[6:].strip()
            elif line.startswith('data:'): data.append(line[5:].lstrip())
            elif line.startswith('id:'):
                try: rid=int(line[3:].strip())
                except Exception: rid=line[3:].strip()
        if not data and not event: return None
        raw='\n'.join(data)
        try: parsed=json.loads(raw)
        except Exception: parsed=None
        return {'t':time.time(),'event':event,'data':raw,'json':parsed,'id':rid,'label':self.label}
    def close(self):
        self.closed=True
        try: self.resp.close()
        except Exception: pass
        try: self.conn.close()
        except Exception: pass
    def wait_for(self,timeout=60,predicate=None,after=None):
        deadline=time.time()+timeout
        # first drain existing events matching
        while time.time()<deadline:
            try: ev=self.queue.get(timeout=min(0.5,max(0.01,deadline-time.time())))
            except queue.Empty: continue
            if after is not None and ev['t']<after: continue
            if predicate is None or predicate(ev): return ev
        return None
    def wait_terminal(self,timeout=300,after=None):
        def pred(ev):
            if ev.get('event')!='runtime_event': return False
            d=ev.get('data') or ''
            return any(x in d for x in TERMINAL)
        return self.wait_for(timeout=timeout,predicate=pred,after=after)
    def has_snapshot(self):
        with self.lock: return any(ev.get('event')=='snapshot' for ev in self.events)

class ServerProcess:
    def __init__(self,root,home,repo,model=None,token=None,extra_args=None,log_path=None):
        self.root=root; self.home=home; self.repo=repo; self.model=model; self.token=token or secrets.token_urlsafe(36)
        self.port=free_port(); self.addr=f'127.0.0.1:{self.port}'; self.base=f'http://127.0.0.1:{self.port}'
        sec=os.path.join(home,'secrets'); os.makedirs(sec,exist_ok=True)
        token_path=os.path.join(sec,'r4-server-token.json')
        with open(token_path,'w') as f: json.dump({'tokens':[{'name':'r4','scopes':['read','write'],'token':self.token}]},f)
        os.chmod(token_path,0o600)
        ready=os.path.join(root,'server-ready.json')
        self.ready_path=ready; self.log_path=log_path or os.path.join(root,'server.log')
        args=[BIN,'--repo',repo,'server','--listen',self.addr,'--token-file',token_path,'--allow-full-access','--auto-approve','--shutdown-grace-secs','5','--ready-file',ready]
        if model: args+=['--model',model]
        if extra_args: args+=list(extra_args)
        env=env_for(home,'glm'); env['LEVELER_SERVER_SHUTDOWN_GRACE_SECS']='5'
        self.logf=open(self.log_path,'w'); self.started_epoch=time.time()
        self.proc=subprocess.Popen(args,cwd=repo,env=env,stdout=self.logf,stderr=subprocess.STDOUT)
        self.ready=None
        deadline=time.time()+45
        while time.time()<deadline:
            if self.proc.poll() is not None: break
            try:
                st,body=self.request('GET','/readyz',auth=False,timeout=2)
                if st==200 and body.get('status')=='ready': break
            except Exception: pass
            time.sleep(0.1)
        try:
            if os.path.exists(ready): self.ready=json.load(open(ready))
        except Exception: pass
    def alive(self): return self.proc.poll() is None
    def request(self,method,path,body=None,key=None,auth=True,timeout=45,headers=None):
        h={'Content-Type':'application/json'}
        if auth: h['Authorization']=f'Bearer {self.token}'
        if key: h['Idempotency-Key']=key
        if headers: h.update(headers)
        data=json.dumps(body).encode() if body is not None else (b'' if method in ('POST','PUT','DELETE') else None)
        req=urllib.request.Request(self.base+path,data=data,headers=h,method=method)
        try:
            with urllib.request.urlopen(req,timeout=timeout) as r:
                raw=r.read(); st=r.status
            try: parsed=json.loads(raw)
            except Exception: parsed=raw.decode('utf-8','replace')
            return st,parsed
        except urllib.error.HTTPError as e:
            raw=e.read()
            try: parsed=json.loads(raw)
            except Exception: parsed=raw.decode('utf-8','replace')
            return e.code,parsed
    def create_session(self,goal,mode='full_access',model=None,key=None):
        key=key or 'create-'+secrets.token_hex(8)
        body={'goal':goal,'mode':mode,'workspace':'default'}
        if model or self.model: body['model']=model or self.model
        st,b=self.request('POST','/v1/sessions',body=body,key=key)
        if st not in (200,201): raise RuntimeError(f'create session {st}: {b}')
        return b['session']['id'],b
    def snapshot(self,sid): return self.request('GET',f'/v1/sessions/{sid}')[1]
    def capabilities(self): return self.request('GET','/v1/capabilities')[1]
    def open_sse(self,sid,label='sse'):
        return SSEStream('127.0.0.1',self.port,f'/v1/sessions/{sid}/events',self.token,label)
    def send_message(self,sid,content,key=None,wait_terminal=None,sse=None,timeout=300):
        key=key or 'msg-'+secrets.token_hex(8)
        st,b=self.request('POST',f'/v1/sessions/{sid}/messages',body={'content':content},key=key)
        if st!=202: raise RuntimeError(f'send message {st}: {b}')
        t_ack=time.time()
        term=None
        if sse is not None:
            term=sse.wait_terminal(timeout=timeout,after=t_ack-0.01)
        return {'ack_status':st,'ack':b,'key':key,'sent_epoch':t_ack,'terminal_event':term,'terminal_epoch':(term['t'] if term else None)}
    def cancel_turn(self,sid,key=None):
        key=key or 'cancel-'+secrets.token_hex(8)
        return self.request('POST',f'/v1/sessions/{sid}/turns/cancel',body=None,key=key)
    def stop(self,sig=signal.SIGTERM,timeout=20):
        if self.proc.poll() is None:
            try: self.proc.send_signal(sig)
            except Exception: pass
            try: self.proc.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                try: self.proc.kill()
                except Exception: pass
                try: self.proc.wait(timeout=5)
                except Exception: pass
        rc=self.proc.returncode
        try: self.logf.close()
        except Exception: pass
        return rc
    def log_tail(self,chars=1000):
        try: return open(self.log_path).read()[-chars:]
        except Exception: return ''

def extract_final_text(snapshot):
    # walk snapshot messages/content conservatively for last assistant text
    texts=[]
    def walk(obj):
        if isinstance(obj,dict):
            role=obj.get('role') or obj.get('sender') or obj.get('author')
            if role in ('assistant','agent'):
                for k in ('content','text'):
                    v=obj.get(k)
                    if isinstance(v,str) and v.strip(): texts.append(v)
                    elif isinstance(v,list):
                        for x in v:
                            if isinstance(x,dict) and isinstance(x.get('text'),str) and x.get('text').strip(): texts.append(x['text'])
            for v in obj.values(): walk(v)
        elif isinstance(obj,list):
            for v in obj: walk(v)
    walk(snapshot)
    return texts[-1] if texts else ''
