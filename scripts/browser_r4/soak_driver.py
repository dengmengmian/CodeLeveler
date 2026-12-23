#!/usr/bin/env python3
import os,sys,json,time,threading,subprocess,tempfile,re,urllib.request,signal,datetime
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from fixture import FixtureServer
from harness import sha256_file

def sh(cmd,timeout=10):
    try: return subprocess.run(cmd,capture_output=True,text=True,timeout=timeout).stdout
    except Exception: return ''

def all_procs():
    out=subprocess.run(['ps','-axo','pid=,ppid=,rss=,command='],capture_output=True,text=True,timeout=8).stdout
    rows=[]
    for l in out.splitlines():
        parts=l.strip().split(None,3)
        if len(parts)<4: continue
        try: pid=int(parts[0]); ppid=int(parts[1]); rss=int(parts[2])
        except Exception: continue
        rows.append({'pid':pid,'ppid':ppid,'rss_kb':rss,'cmd':parts[3]})
    return rows

def footprint_kb(pid):
    try:
        out=subprocess.run(['/usr/bin/footprint','-p',str(pid)],capture_output=True,text=True,timeout=20).stdout
        m=re.search(r'Physical footprint:\s*([0-9.]+)\s*(KB|MB|GB)',out)
        if not m: return None
        v=float(m.group(1)); u=m.group(2)
        return v*1024 if u=='MB' else v*1024*1024 if u=='GB' else v
    except Exception: return None

def fd_count(pid):
    try:
        out=subprocess.run(['/usr/sbin/lsof','-a','-p',str(pid),'-d','0-2047','-Fn'],capture_output=True,text=True,timeout=10).stdout
        return sum(1 for l in out.splitlines() if l.startswith('f'))
    except Exception: return None

def tcp_count(pids):
    if not pids: return 0
    expr=' '.join(f'-p {p}' for p in pids)
    try:
        out=subprocess.run(f'/usr/sbin/lsof -a {expr} -iTCP -Fn',shell=True,capture_output=True,text=True,timeout=10).stdout
        return out.count('\n') if out else 0
    except Exception: return None

def dirs_for(prefix):
    tmproot=tempfile.gettempdir()
    bases={os.path.realpath(tmproot), tmproot}
    res=[]
    for base in bases:
        try:
            for n in os.listdir(base):
                if n.startswith(prefix):
                    real=os.path.realpath(os.path.join(base,n))
                    if real not in res: res.append(real)
        except Exception: pass
    return sorted(res)

def dir_usage_kb(paths):
    total=0; files=0; dirs=0
    for p in paths:
        for base,ds,fs in os.walk(p):
            dirs+=1
            for f in fs:
                try: total+=os.path.getsize(os.path.join(base,f)); files+=1
                except Exception: pass
    return {'bytes':total,'files':files,'dirs':dirs}

def main():
    test_bin=sys.argv[1]
    out_prefix=sys.argv[2] if len(sys.argv)>2 else '/tmp/r4_soak_run'
    minutes=float(sys.argv[3]) if len(sys.argv)>3 else 65.0
    interval=float(sys.argv[4]) if len(sys.argv)>4 else 4.0
    sample_every=10.0
    srv=FixtureServer().start()
    log_path=out_prefix+'.stdout.log'; cycles_path=out_prefix+'.cycles.jsonl'
    series_path=out_prefix+'.series.jsonl'
    env=dict(os.environ)
    env.update({'R4_SOAK_URL':srv.url,'R4_SOAK_MINUTES':str(minutes),'R4_SOAK_INTERVAL_S':str(interval),'R4_SOAK_OUT':cycles_path,'LEVELER_BROWSER_ACCEPTANCE':'chrome','TERM':'xterm-256color'})
    for k in ('HTTP_PROXY','HTTPS_PROXY','ALL_PROXY','http_proxy','https_proxy','all_proxy'): env.pop(k,None)
    started=time.time()
    log=open(log_path,'w')
    proc=subprocess.Popen([test_bin,'--ignored','--nocapture','--test-threads=1'],stdout=log,stderr=subprocess.STDOUT,env=env,cwd=os.path.dirname(test_bin))
    host_pid=proc.pid
    stop=threading.Event(); series=[]; dirs_seen=set(); footprint_samples=[]
    def monitor():
        n=0
        while not stop.is_set():
            ts=time.time()
            procs=all_procs()
            mine=[p for p in procs if 'leveler-r4-soak-' in p['cmd']]
            my_host=[p for p in procs if p['pid']==host_pid]
            dirs=dirs_for('leveler-r4-soak-')
            dirs_seen.update(dirs)
            usage=dir_usage_kb(dirs)
            fds=fd_count(host_pid)
            sample={'t':ts,'elapsed_s':round(ts-started,2),'host_rss_kb':my_host[0]['rss_kb'] if my_host else None,'host_fds':fds,'browser_proc_count':len(mine),'browser_main_count':sum(1 for p in mine if '--user-data-dir=' in p['cmd'] and '--type=' not in p['cmd']),'browser_rss_sum_kb':sum(p['rss_kb'] for p in mine),'browser_tcp_lines':tcp_count([p['pid'] for p in mine]) if mine else 0,'profile_disk':usage,'live_roots':len(dirs),'dirs':dirs}
            try:
                with urllib.request.urlopen(srv.url+'/admin/summary',timeout=2) as r: api=json.load(r)
                sample['server']={'requests':api['requests'],'saves':api['saves'],'mutations_count':sum(api['mutations'].values()),'mutations':api['mutations'],'popup_signals':len(api['popup_signals']),'drafts':api['drafts']}
            except Exception as e: sample['server_error']=str(e)
            if n%6==0:
                fp={'t':ts,'host_footprint_kb':footprint_kb(host_pid)}
                mains=[p['pid'] for p in mine if '--user-data-dir=' in p['cmd'] and '--type=' not in p['cmd']]
                if mains: fp['browser_main_pid']=mains[0]; fp['browser_main_footprint_kb']=footprint_kb(mains[0])
                footprint_samples.append(fp)
            series.append(sample)
            n+=1
            stop.wait(sample_every)
    t=threading.Thread(target=monitor,daemon=True); t.start()
    rc=proc.wait()
    stop.set(); t.join(timeout=5)
    ended=time.time()
    # final server snapshot
    try:
        with urllib.request.urlopen(srv.url+'/admin/summary',timeout=3) as r: server_final=json.load(r)
    except Exception as e: server_final={'error':str(e)}
    # leftover processes and cleanup (only test-owned root prefix)
    leftovers=[]
    for p in all_procs():
        if 'leveler-r4-soak-' in p['cmd']:
            leftovers.append(p)
    killed=[]
    if leftovers:
        for p in leftovers:
            try: os.kill(p['pid'],signal.SIGKILL); killed.append(p['pid'])
            except Exception: pass
    # dirs remaining
    dirs_remaining=dirs_for('leveler-r4-soak-')
    for d in dirs_remaining:
        try:
            import shutil; shutil.rmtree(d,ignore_errors=True)
        except Exception: pass
    log.close()
    srv.stop()
    with open(series_path,'w') as f:
        for row in series: f.write(json.dumps(row)+'\n')
    with open(out_prefix+'.footprint.json','w') as f: json.dump(footprint_samples,f,indent=2)
    summary_line=None
    for line in open(log_path):
        if line.startswith('R4_SOAK_SUMMARY '):
            try: summary_line=json.loads(line[len('R4_SOAK_SUMMARY '):])
            except Exception: pass
    result={'test_bin':test_bin,'test_bin_sha256':sha256_file(test_bin),'minutes':minutes,'interval_s':interval,'started_at':datetime.datetime.fromtimestamp(started,datetime.timezone.utc).isoformat(),'ended_at':datetime.datetime.fromtimestamp(ended,datetime.timezone.utc).isoformat(),'rc':rc,'wall_s':round(ended-started,2),'summary':summary_line,'server_final':{k:(v if k not in ('paths','saves_list','items') else len(v)) for k,v in server_final.items()},'series_samples':len(series),'peak_browser_proc_count':max((s['browser_proc_count'] for s in series),default=0),'peak_browser_rss_sum_kb':max((s['browser_rss_sum_kb'] for s in series),default=0),'peak_host_fds':max((s['host_fds'] for s in series if s.get('host_fds') is not None),default=0),'first_sample':series[0] if series else None,'last_sample':series[-1] if series else None,'leftovers_before_cleanup':leftovers,'killed_leftovers':killed,'dirs_remaining_cleaned':dirs_remaining,'series_path':series_path,'cycles_path':cycles_path,'log_path':log_path}
    with open(out_prefix+'.summary.json','w') as f: json.dump(result,f,indent=2)
    print(json.dumps(result,indent=2)[:5000])
if __name__=='__main__': main()
