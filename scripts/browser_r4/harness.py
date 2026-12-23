#!/usr/bin/env python3
import os,sys,json,time,subprocess,tempfile,shutil,hashlib,threading,re,datetime,signal
ROOT=os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BIN=os.environ.get('R4_BIN', os.path.join(ROOT,'target','release','leveler'))
MODEL_GLM='taotoken/glm-5.3-taotoken'
MODEL_DS='deepseek/deepseek-v4.1-flash-1214'
GLM_CFG='''default_model = "taotoken/glm-5.3-taotoken"
lang = "en"

[providers.taotoken]
base_url = "https://taotoken.net/api/v1"
api_key_env = "TAOTOKEN_API_KEY"
timeouts = { connect_seconds = 20, request_seconds = 600, idle_stream_seconds = 120 }

[models."glm-5.3-taotoken"]
provider = "taotoken"
model_id = "glm-5.3"
context_window = 1000000
reliable_context = 786432
max_output_tokens = 128000
parallel_tool_calls = false
max_parallel_tool_calls = 1
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "max"
vision = false
'''
DS_CFG='''default_model = "deepseek/deepseek-v4.1-flash-1214"
lang = "en"

[providers.deepseek]
base_url = "https://taotoken.net/api/v1"
api_key_env = "DEEPSEEK_API_KEY"
timeouts = { connect_seconds = 20, request_seconds = 600, idle_stream_seconds = 120 }

[models."deepseek-v4.1-flash-1214"]
provider = "deepseek"
model_id = "deepseek-v4.1-flash-1214"
context_window = 1000000
reliable_context = 786432
max_output_tokens = 384000
parallel_tool_calls = true
max_parallel_tool_calls = 1
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "max"
thinking_supports_forced_tool_choice = false
passback_reasoning_content = true
vision = true
'''

def deepseek_key():
    k=os.environ.get('DEEPSEEK_API_KEY')
    if k: return k
    p=os.path.expanduser('~/.leveler/deepseek.env')
    if os.path.exists(p):
        for line in open(p):
            line=line.strip()
            if line.startswith('export DEEPSEEK_API_KEY='):
                return line.split('=',1)[1].strip().strip("'\"")
            if line.startswith('DEEPSEEK_API_KEY='):
                return line.split('=',1)[1].strip().strip("'\"")
    return None

def sha256_file(path):
    h=hashlib.sha256()
    with open(path,'rb') as f:
        for b in iter(lambda:f.read(1<<20),b''): h.update(b)
    return h.hexdigest()

def binary_identity(bin_path=None):
    p=bin_path or BIN
    try: ver=subprocess.run([p,'--version'],capture_output=True,text=True,timeout=15).stdout.strip()
    except Exception as e: ver=f'unknown:{e}'
    return {'path':p,'sha256':sha256_file(p) if os.path.exists(p) else None,'version':ver}

def make_workspace(prefix='r4', provider='glm', files=None, git=True):
    root=tempfile.mkdtemp(prefix=f'{prefix}-')
    home=os.path.join(root,'home'); repo=os.path.join(root,'repo')
    os.makedirs(home); os.makedirs(os.path.join(repo,'.leveler'))
    with open(os.path.join(home,'config.toml'),'w') as f: f.write(GLM_CFG if provider=='glm' else DS_CFG)
    with open(os.path.join(repo,'.leveler','config.yaml'),'w') as f: f.write('{}\n')
    if files:
        for rel,body in files.items():
            p=os.path.join(repo,rel); os.makedirs(os.path.dirname(p),exist_ok=True)
            if isinstance(body,bytes): open(p,'wb').write(body)
            else: open(p,'w').write(body)
    if git:
        subprocess.run(['git','init','-q'],cwd=repo,check=False)
        subprocess.run(['git','config','user.email','r4@local'],cwd=repo,check=False)
        subprocess.run(['git','config','user.name','r4'],cwd=repo,check=False)
        subprocess.run(['git','add','-A'],cwd=repo,check=False)
        subprocess.run(['git','commit','-q','-m','seed'],cwd=repo,check=False)
    return root,home,repo

def env_for(home, provider='glm', extra=None):
    env=dict(os.environ); env['LEVELER_HOME']=home; env['HOME']=home; env['TERM']='xterm-256color'; env['COLORTERM']='truecolor'
    # prevent inherited proxies from altering local traffic or provider routing
    for k in ('HTTP_PROXY','HTTPS_PROXY','ALL_PROXY','http_proxy','https_proxy','all_proxy'):
        env.pop(k,None)
    if provider=='deepseek':
        k=deepseek_key()
        if k: env['DEEPSEEK_API_KEY']=k
        else: env.pop('DEEPSEEK_API_KEY',None)
    if extra: env.update({k:str(v) for k,v in extra.items()})
    return env

def run_cmd(root, home, args, provider='glm', timeout=60, input_text=None):
    env=env_for(home,provider)
    return subprocess.run([BIN]+args,cwd=os.path.join(root,'repo') if os.path.isdir(os.path.join(root,'repo')) else root,env=env,capture_output=True,text=True,timeout=timeout,input=input_text)

class ProcMonitor:
    def __init__(self, root, interval=0.12):
        self.root=root; self.real=os.path.realpath(root); self.base=os.path.basename(root); self.interval=interval
        self.stop_evt=threading.Event(); self.samples=[]; self.launch_pids=[]; self.main_pids=set(); self.peak=0; self.thread=threading.Thread(target=self._loop,daemon=True)
    def _match(self,line):
        cmd=line.split(None,4)[4] if len(line.split(None,4))>=5 else ''
        if self.root in cmd or self.real in cmd or (self.base and self.base in cmd): return cmd
        return None
    def _loop(self):
        while not self.stop_evt.is_set():
            try: out=subprocess.run(['ps','-axo','pid=,ppid=,rss=,stat=,command='],capture_output=True,text=True,timeout=5).stdout
            except Exception: out=''
            rows=[]; procs=[]
            for line in out.splitlines():
                cmd=self._match(line)
                if not cmd: continue
                parts=line.strip().split(None,4)
                try: pid=int(parts[0]); ppid=int(parts[1]); rss=int(parts[2]); stat=parts[3]
                except Exception: continue
                rows.append((pid,ppid,rss,stat,cmd))
                # only count browser-ish processes launched under our isolated dirs
                if '--user-data-dir=' in cmd and '--type=' not in cmd:
                    if pid not in self.main_pids:
                        self.main_pids.add(pid); self.launch_pids.append(pid)
            if rows:
                self.samples.append({'t':time.time(),'procs':rows})
                self.peak=max(self.peak,len(rows))
            time.sleep(self.interval)
    def start(self): self.thread.start()
    def stop(self):
        self.stop_evt.set(); self.thread.join(timeout=2)
    def leftovers(self):
        try: out=subprocess.run(['ps','-axo','pid=,ppid=,rss=,stat=,command='],capture_output=True,text=True,timeout=5).stdout
        except Exception: return []
        res=[]
        for line in out.splitlines():
            if self._match(line): res.append(line.strip())
        return res
    def kill_leftovers(self):
        killed=[]
        for line in self.leftovers():
            try: pid=int(line.strip().split()[0]); os.kill(pid,signal.SIGKILL); killed.append(pid)
            except Exception: pass
        return killed

def parse_events(lines):
    evs=[]; types={}; calls=[]; results={}; usages=[]; final_text=''; stop=None; session_id=None; completed_rounds=None
    for line in lines:
        line=line.strip()
        if not line.startswith('{'): continue
        try: d=json.loads(line)
        except Exception: continue
        t=d.get('type','')
        types[t]=types.get(t,0)+1
        if t=='session_started' and d.get('session_id'): session_id=d['session_id']
        elif t=='tool_call':
            try: args=json.loads(d.get('arguments') or '{}')
            except Exception: args={'_raw':d.get('arguments')}
            calls.append({'id':d.get('id'),'tool':d.get('tool'),'arguments':args})
        elif t=='tool_result':
            results[d.get('id')]={'id':d.get('id'),'tool':d.get('tool'),'is_error':d.get('is_error'),'execution_status':d.get('execution_status'),'stop':d.get('stop'),'exit_code':d.get('exit_code'),'preview':d.get('preview')}
        elif t=='usage':
            usages.append({k:d.get(k,0) for k in ('input_tokens','cached_input_tokens','output_tokens','reasoning_tokens')})
        elif t=='finished': final_text=d.get('text') or final_text
        elif t=='assistant_text': final_text=d.get('text') or final_text
        elif t=='session_completed':
            stop=d.get('stop_reason') or stop; session_id=d.get('session_id') or session_id; completed_rounds=d.get('rounds')
    totals={k:sum(u.get(k,0) for u in usages) for k in ('input_tokens','cached_input_tokens','output_tokens','reasoning_tokens')}
    totals['fresh_input_tokens']=max(0,totals['input_tokens']-totals['cached_input_tokens'])
    tools=[]
    for c in calls:
        r=results.get(c['id'],{})
        tools.append({**c,'result':r})
    return {'types':types,'tool_calls':tools,'tool_call_count':len(tools),'tool_error_count':sum(1 for t in tools if t.get('result',{}).get('is_error')),'usage':totals,'usage_requests':len(usages),'final':final_text,'stop':stop,'session_id':session_id,'rounds':completed_rounds if completed_rounds is not None else len(usages)}

def run_agent(root, home, task, provider='glm', resume=None, model=None, permission='full-access', timeout=300, extra_args=None, monitor=True, env_extra=None):
    repo=os.path.join(root,'repo')
    args=[BIN,'--repo',repo,'run']
    if resume: args+=['--resume',resume]
    args+=[task,'--output','jsonl','--permission',permission]
    if model: args+=['--model',model]
    if extra_args: args+=list(extra_args)
    env=env_for(home,provider,env_extra)
    pm=ProcMonitor(root) if monitor else None
    if pm: pm.start()
    t0=time.monotonic(); start_epoch=time.time(); stdout=''; stderr=''; rc=None
    try:
        p=subprocess.run(args,cwd=repo,env=env,capture_output=True,text=True,timeout=timeout)
        rc=p.returncode; stdout=p.stdout; stderr=p.stderr
    except subprocess.TimeoutExpired as e:
        rc=124; stdout=e.stdout.decode() if isinstance(e.stdout,bytes) else (e.stdout or ''); stderr=(e.stderr.decode() if isinstance(e.stderr,bytes) else (e.stderr or ''))+'\nTIMEOUT'
    dur=time.monotonic()-t0; end_epoch=time.time()
    if pm: pm.stop()
    leftovers_before = pm.leftovers() if pm else []
    killed = pm.kill_leftovers() if (pm and leftovers_before) else []
    res=parse_events(stdout.splitlines())
    res.update({'label':'','task':task,'returncode':rc,'duration_s':round(dur,3),'start_epoch':start_epoch,'end_epoch':end_epoch,'stderr':stderr[-3000:] if stderr else '', 'binary':binary_identity(), 'provider':provider,'model':model or (MODEL_GLM if provider=='glm' else MODEL_DS), 'started_at':datetime.datetime.now(datetime.timezone.utc).isoformat().replace('+00:00','Z'), 'monitor': ({'main_pids':sorted(pm.main_pids),'launch_count':len(pm.main_pids),'peak_processes':pm.peak,'leftover_before_cleanup':leftovers_before,'killed_leftovers':killed} if pm else None)})
    return res

def sanitize(obj, replacements=None):
    s=json.dumps(obj,ensure_ascii=False)
    reps=replacements or []
    for a,b in reps: s=s.replace(a,b)
    # generic sanitization of temp roots and usernames
    s=re.sub(r'/private/var/folders/[^"\s]+/T/[^"\s/]+', '<TMP>', s)
    s=re.sub(r'/var/folders/[^"\s]+/T/[^"\s/]+', '<TMP>', s)
    s=re.sub(r'/Users/[A-Za-z0-9_.-]+', '<USER>', s)
    s=re.sub(r'(api_key|authorization|token|password)\s*[=:]\s*[^"\s,}]+', r'\1=<redacted>', s, flags=re.I)
    return s

def summarize(res):
    return {
      'label':res.get('label'), 'binary':res.get('binary'), 'provider':res.get('provider'),'model':res.get('model'),'started_at':res.get('started_at'),
      'returncode':res.get('returncode'),'status':res.get('status',''), 'duration_s':res.get('duration_s'),
      'session_id':res.get('session_id'),'rounds':res.get('rounds'),'stop':res.get('stop'),'final':res.get('final'),
      'usage':res.get('usage'),'usage_requests':res.get('usage_requests'),'tool_call_count':res.get('tool_call_count'),'tool_error_count':res.get('tool_error_count'),
      'tool_calls':res.get('tool_calls'),'monitor':res.get('monitor'),'stderr':res.get('stderr'),'task':res.get('task')
    }

def browser_count_under(root):
    # count any chrome browser processes referencing this isolated root
    out=subprocess.run(['ps','-axo','pid=,ppid=,rss=,stat=,command='],capture_output=True,text=True).stdout
    rows=[]
    for l in out.splitlines():
        if root in l or os.path.realpath(root) in l:
            rows.append(l.strip())
    return rows

def find_sessions_db(home):
    for base,dirs,files in os.walk(home):
        if 'sessions.db' in files: return os.path.join(base,'sessions.db')
    return None

def latest_session_id(root,home,res=None):
    if res and res.get('session_id'): return res['session_id']
    return None
