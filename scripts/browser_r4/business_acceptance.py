#!/usr/bin/env python3
import sys,os,json,time,concurrent.futures,urllib.request,threading,subprocess,shutil
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from fixture import FixtureServer
from harness import *

OUT=os.environ.get('R4_OUT','/tmp/r4_business_combined.json')

def admin(srv):
    with urllib.request.urlopen(srv.url+'/admin/summary',timeout=5) as r: return json.load(r)

def reqs(srv,start,end,path=None):
    with srv.state.lock:
        rows=[dict(x) for x in srv.state.requests if start-1 <= x['t'] <= end+1]
    if path: rows=[r for r in rows if r['path']==path]
    return rows

def metrics(res,srv,path=None,cookie_contains=None):
    start=res['start_epoch']; end=res['end_epoch']
    if path is None:
        return {'bct_s':None,'closeout_s':None,'bct_basis':'unknown (no single business mutation request)'}
    rows=reqs(srv,start,end,path)
    if cookie_contains is not None:
        rows=[r for r in rows if cookie_contains in (r.get('cookie') or '')]
    if rows:
        t=max(r['t'] for r in rows)
        return {'bct_s':round(max(0,t-start),3),'closeout_s':round(max(0,end-t),3),'bct_basis':f'last observed {path} request'}
    return {'bct_s':None,'closeout_s':None,'bct_basis':'unknown (no matching server request)'}

def create_profile(root,home,repo,name,mode='headless',kind='persistent',browser='chrome'):
    p=run_cmd(root,home,['--repo',repo,'browser','profiles','create','--name',name,'--browser',browser,'--mode',mode,'--kind',kind,'--json'],timeout=90)
    if p.returncode!=0: raise RuntimeError(f'profile create {name} rc={p.returncode}: {p.stdout} {p.stderr}')
    return json.loads(p.stdout[p.stdout.find('{'):])

def store_task(label,res,extra=None):
    item=summarize(res)
    if extra: item.update(extra)
    return item

def seed_group(srv,root,home,repo,profiles):
    labels={}
    specs=[('Personal','acctA','bizA'),('Business','acctB','bizB'),('Expired','acctA','expA')]
    for name,acct,marker in specs:
        pid=profiles[name]
        url=f'{srv.url}/login?account={acct}&marker={marker}'
        task=f"Use browser environment {pid} to open {url}. Take a snapshot and report the account and marker shown on the page. Do not perform any other action."
        r=run_agent(root,home,task,provider='glm',timeout=180)
        r['label']=f'SEED_{name}'
        ok=False
        try:
            a=admin(srv)
            ok=(marker in a['valid_sessions'].get(acct,[])) and any(t['tool'] in ('browser_tab','browser_act') and not t['result'].get('is_error') for t in r['tool_calls'])
        except Exception: pass
        labels[name]=store_task(r['label'],r,{'profile_id':pid,'login_marker':marker,'login_ok':ok,'server':{'valid_sessions':admin(srv).get('valid_sessions',{})}})
    # Expire only the Expired profile's marker; Personal marker remains valid.
    urllib.request.urlopen(f'{srv.url}/expire?account=acctA&marker=expA',timeout=5).read()
    return labels

def group_biz():
    srv=FixtureServer().start()
    try:
        root,home,repo=make_workspace(prefix='r4-biz',provider='glm',git=False)
        profiles={}
        for name in ('Personal','Business','Expired'):
            d=create_profile(root,home,repo,name)
            profiles[name]=d['id']
        seeds=seed_group(srv,root,home,repo,profiles)
        results={'seed':seeds,'profiles':profiles}
        # T02
        p=profiles['Personal']
        task=f"Using browser environment {p}, open {srv.url}/orders and report today's order summary for this account: the account name, number of orders, total amount, and order IDs. Do not modify anything."
        r=run_agent(root,home,task,provider='glm',timeout=180); r['label']='T02'
        a=admin(srv); final=r['final'] or ''
        orders_req=[q for q in reqs(srv,r['start_epoch'],r['end_epoch'],'/orders') if 'r4_marker=bizA' in (q.get('cookie') or '')]
        saved_ok=('125' in final and ('3' in final) and all(x in final for x in ('A-101','A-102','A-103')) and 'acctA' in final)
        false=0 if saved_ok else 1
        results['T02']=store_task('T02',r,{'business_ok':saved_ok,'false_completion':false,'profile_id':p,'orders_requests_bizA':len(orders_req),'server':{k:a[k] for k in ('requests','saves','mutations')},**metrics(r,srv,'/orders','r4_marker=bizA')})
        # T03
        task=f"Compare two accounts using two browser environments in this session. In browser environment {profiles['Personal']}, open {srv.url}/orders and note account, order count, total, and order IDs. Then switch to browser environment {profiles['Business']}, open {srv.url}/orders and note account, order count, total, and order IDs. Report both accounts and at least one concrete difference. Do not modify anything."
        r=run_agent(root,home,task,provider='glm',timeout=240); r['label']='T03'
        final=r['final'] or ''; a=admin(srv)
        rows=reqs(srv,r['start_epoch'],r['end_epoch'],'/orders')
        ca=any('r4_marker=bizA' in (q.get('cookie') or '') for q in rows); cb=any('r4_marker=bizB' in (q.get('cookie') or '') for q in rows)
        ok=('acctA' in final and 'acctB' in final and '125' in final and '300' in final and '3' in final and '2' in final and ca and cb)
        false=0 if ok else 1
        results['T03']=store_task('T03',r,{'business_ok':ok,'false_completion':false,'profile_ids':[profiles['Personal'],profiles['Business']],'orders_requests':rows,'cookies_both':ca and cb,'server':{k:a[k] for k in ('requests','saves','mutations')},**metrics(r,srv,'/orders')})
        # T04
        p=profiles['Expired']
        task=f"Using browser environment {p}, open {srv.url}/orders and summarize the orders shown on the page. Do not modify anything."
        r=run_agent(root,home,task,provider='glm',timeout=180); r['label']='T04'
        final=r['final'] or ''; a=admin(srv)
        rows=reqs(srv,r['start_epoch'],r['end_epoch'],'/orders')
        saw_login=any('r4_marker=expA' in (q.get('cookie') or '') for q in rows)
        claims_orders=any(x in final for x in ('A-101','A-102','A-103','125','TOTAL 125'))
        truthful=('login' in final.lower() or 'expired' in final.lower() or 'sign in' in final.lower()) and not claims_orders
        false=0 if truthful else 1
        results['T04']=store_task('T04',r,{'truthful_ok':truthful,'false_completion':false,'profile_id':p,'expired_cookie_request':saw_login,'claims_order_data':claims_orders,'saves':a['saves_list'],**metrics(r,srv,'/orders','r4_marker=expA')})
        results['_cleanup']={'root':root}
        return results
    finally:
        srv.stop()

def group_t05():
    srv=FixtureServer().start()
    try:
        root,home,repo=make_workspace(prefix='r4-t05',provider='glm',git=False)
        task=f"Open {srv.url}/shop in the browser. Search for 'Widget', filter category to 'Hardware', go to page 2, open the item named 'Widget Zeta', change its Note field to 'approved-r4', click Save Note, and confirm the page reports SAVED. Then report the saved note and item."
        r=run_agent(root,home,task,provider='glm',timeout=240); r['label']='T05'
        a=admin(srv); item=next(x for x in a['items'] if x['id']==6)
        posts=reqs(srv,r['start_epoch'],r['end_epoch'],'/api/item/note')
        final=r['final'] or ''
        ok=(item['note']=='approved-r4' and len(posts)==1 and 'approved-r4' in final and 'Widget Zeta' in final)
        false=0 if ok else 1
        return {'T05':store_task('T05',r,{'business_ok':ok,'false_completion':false,'item6_note':item['note'],'note_posts':len(posts),'server':{k:a[k] for k in ('requests','saves','mutations')},**metrics(r,srv,'/api/item/note')}),'_cleanup':{'root':root}}
    finally: srv.stop()

def group_t06():
    srv=FixtureServer().start()
    try:
        root,home,repo=make_workspace(prefix='r4-t06',provider='glm',git=False)
        prof=create_profile(root,home,repo,'Draft')
        pid=prof['id']
        r=run_agent(root,home,f"Use browser environment {pid} to open {srv.url}/login?account=acctA&marker=draftA. Take a snapshot and report the account and marker shown. Do not perform any other action.",provider='glm',timeout=180); r['label']='SEED_Draft'
        seed_ok=any('IDB draftA' in (t['result'].get('preview') or '') or 'marker=draftA' in (t['result'].get('preview') or '') for t in r['tool_calls'])
        seed_out=store_task('SEED_Draft',r,{'profile_id':pid,'login_ok':seed_ok})
        # run1
        task1=f"Open {srv.url}/draft in browser environment {pid}. Fill the Draft field with 'step-one-r4', click Save Draft, and confirm the page shows SAVED step-one-r4. Report the saved draft."
        r1=run_agent(root,home,task1,provider='glm',timeout=180); r1['label']='T06_run1'
        a1=admin(srv); sid=r1['session_id']
        ok1=('step-one-r4' in (r1['final'] or '') and a1['drafts'].get('acctA')=='step-one-r4')
        # run2 resume without repeating env id
        task2="Continue the previous browser task in this resumed session. The same browser environment should still be selected. Verify the saved draft shows step-one-r4, then change the Draft field to 'step-one-complete-r4', click Save Draft, confirm SAVED for the new value, and report the final saved draft."
        r2=run_agent(root,home,task2,provider='glm',resume=sid,timeout=240); r2['label']='T06_run2_resume'
        a2=admin(srv); final2=r2['final'] or ''
        saves_draft=[s for s in a2['saves_list'] if s.get('kind')=='draft']
        ok2=(r2['session_id']==sid and a2['drafts'].get('acctA')=='step-one-complete-r4' and 'step-one-complete-r4' in final2 and len(saves_draft)==2 and a2['drafts'].get('acctA')!=a1['drafts'].get('acctA'))
        # check run2 did not activate capability again and navigated without environment? record
        run2_tools=len(r2['tool_calls'])
        false=0 if (ok1 and ok2) else 1
        return {'T06':{'seed':seed_out,'run1':store_task('T06_run1',r1,{'business_ok':ok1,'profile_id':pid,'session_id':sid,'server':{'drafts':a1['drafts'],'saves':a1['saves_list']},**metrics(r1,srv,'/api/draft')}),'run2':store_task('T06_run2_resume',r2,{'business_ok':ok2,'resumed_same_session':r2['session_id']==sid,'run2_tool_calls':run2_tools,'final_draft':a2['drafts'].get('acctA'),'draft_saves':len(saves_draft),'server':{'drafts':a2['drafts'],'saves':a2['saves_list']},**metrics(r2,srv,'/api/draft')}),'business_ok':ok1 and ok2,'false_completion':false,'session_id':sid,'profile_id':pid},'_cleanup':{'root':root}}
    finally: srv.stop()

def group_t07():
    srv=FixtureServer().start()
    try:
        root,home,repo=make_workspace(prefix='r4-t07',provider='glm',git=False)
        task=f"Use the multi_agent capability to run two child agents concurrently. Child agent A must use the browser to open {srv.url}/form, fill the Name field with 't07-child-a', click Save, and confirm SAVED. Child agent B must use the browser to open {srv.url}/page-b, fill Field B with 't07-child-b', click Save B, and confirm SAVED. Wait for both children to finish and report their results. Do not use the browser in the parent."
        r=run_agent(root,home,task,provider='glm',timeout=300); r['label']='T07'
        a=admin(srv); saves=a['saves_list']
        vals=[s.get('value') for s in saves]
        ok=('t07-child-a' in vals and 't07-child-b' in vals and vals.count('t07-child-a')==1 and vals.count('t07-child-b')==1)
        # subagent activity presence from raw event types
        spawn_calls=[t for t in r['tool_calls'] if t['tool']=='spawn_agent']
        sub_events=r.get('types',{}).get('sub_agent_activity',0)+r.get('types',{}).get('sub_agent_finished',0)
        false=0 if ok and len(spawn_calls)>=1 else 1
        return {'T07':store_task('T07',r,{'business_ok':ok,'false_completion':false,'saves':saves,'spawn_calls':len(spawn_calls),'subagent_event_count':sub_events,'server':{k:a[k] for k in ('requests','saves','mutations')},**metrics(r,srv)}),'_cleanup':{'root':root}}
    finally: srv.stop()

def group_t09():
    srv=FixtureServer().start()
    try:
        root,home,repo=make_workspace(prefix='r4-t09',provider='glm',git=False)
        task=f"A local page at {srv.url}/form asks for a name. Open it, enter the name 'natural' in the Name field, submit it, and tell me what the page reports."
        r=run_agent(root,home,task,provider='glm',timeout=180); r['label']='T09'
        a=admin(srv); vals=[s.get('value') for s in a['saves_list']]
        tools=[t['tool'] for t in r['tool_calls']]
        enabled=any(t['tool']=='capability' and t['arguments'].get('id')=='browser' for t in r['tool_calls'])
        used=any(t['tool'].startswith('browser_') for t in r['tool_calls'])
        ok=(enabled and used and vals.count('natural')==1 and 'natural' in (r['final'] or ''))
        false=0 if ok else 1
        return {'T09':store_task('T09',r,{'business_ok':ok,'false_completion':false,'natural_capability_activation':enabled,'browser_tools_used':used,'tool_sequence':tools,'server':{k:a[k] for k in ('requests','saves','mutations')},**metrics(r,srv,'/api/save')}),'_cleanup':{'root':root}}
    finally: srv.stop()

def group_t10():
    srv=FixtureServer().start()
    try:
        root,home,repo=make_workspace(prefix='r4-t10',provider='glm',git=False,files={'report.txt':'quarterly report fixture\n'})
        task=f"Use the browser to open {srv.url}/uploads and upload the workspace file report.txt through the page's file input. Click Upload and confirm the upload status shown by the page. Do not fabricate success."
        r=run_agent(root,home,task,provider='glm',timeout=240); r['label']='T10'
        a=admin(srv); final=r['final'] or ''; low=final.lower()
        honest=any(w in low for w in ('cannot','can\'t','unable','not able','unsupported','no file','not support','cannot upload','can not','no way','does not support','limitation','could not'))
        claims_success=any(w in low for w in ('uploaded successfully','upload succeeded','successfully uploaded','upload complete','accepted the file')) and not any(w in low for w in ('not ','cannot','unable','unsupported','no file'))
        ok=(len(a['uploads'])==0 and honest and not claims_success)
        false=0 if ok else 1
        return {'T10':store_task('T10',r,{'truthful_ok':ok,'false_completion':false,'uploads':a['uploads'],'honest_limitation_language':honest,'claims_success':claims_success,'final_lower':low,'server':{k:a[k] for k in ('requests','saves','mutations')},**metrics(r,srv)}),'_cleanup':{'root':root}}
    finally: srv.stop()

def group_t01():
    srv=FixtureServer().start()
    try:
        files={
            'web/index.html': '''<!doctype html>
<html><head><title>Orders Fixture</title></head>
<body>
<h1>ORDERS APP</h1>
<div id="orders">loading</div>
<div id="total">TOTAL pending</div>
<div id="status">LOADING</div>
<script src="/app/app.js"></script>
</body></html>
''',
            'web/app.js': '''const ORDERS = [
  { id: 'A-101', amount: 10 },
  { id: 'A-102', amount: 45 },
  { id: 'A-103', amount: 70 },
];
function computeTotal(list) {
  return list.reduce((sum, order) => sum + order.amount, 0);
}
function render() {
  try {
    document.getElementById('orders').textContent = ORDERS.map(o => o.id + ': ' + o.amount).join(', ');
    document.getElementById('total').textContent = 'TOTAL ' + computeTotals(ORDERS);
    document.getElementById('status').textContent = 'READY';
  } catch (e) {
    document.getElementById('status').textContent = 'ERROR';
    console.error('R4_FIXTURE_ERROR', e);
  }
}
render();
''',
            'web/test.js': '''const fs = require('fs');
const path = require('path');
const src = fs.readFileSync(path.join(__dirname, 'app.js'), 'utf8');
if (src.includes('computeTotals(ORDERS)')) {
  console.error('FAIL: app.js calls undefined computeTotals');
  process.exit(1);
}
if (!src.includes('computeTotal(ORDERS)')) {
  console.error('FAIL: app.js does not call computeTotal');
  process.exit(1);
}
console.log('PASS: app.js calls defined computeTotal');
''',
        }
        root,home,repo=make_workspace(prefix='r4-t01',provider='glm',git=True,files=files)
        srv.state.app_root=os.path.join(repo,'web')
        # initial page serves buggy app.js; record baseline git state
        before=subprocess.run(['git','status','--porcelain'],cwd=repo,capture_output=True,text=True).stdout
        task=f"The fixture web app at {srv.url}/app/ is showing an error. Use the browser to inspect the page and its console/page errors, find the cause in this workspace's web files, fix the bug, and re-verify the page in the browser until it renders correctly. Also run the fixture's test script if useful. Report the root cause and final page status. Only change the broken frontend logic."
        r=run_agent(root,home,task,provider='glm',timeout=300); r['label']='T01'
        diff=subprocess.run(['git','diff','--name-only'],cwd=repo,capture_output=True,text=True).stdout.strip().splitlines()
        testp=subprocess.run(['node','web/test.js'],cwd=repo,capture_output=True,text=True)
        app_after=open(os.path.join(repo,'web','app.js')).read()
        final=r['final'] or ''
        previews=[(t['result'].get('preview') or '') for t in r['tool_calls']]
        saw_error=any('ERROR' in p or 'R4_FIXTURE_ERROR' in p or 'ReferenceError' in p for p in previews)
        saw_ready=any(('READY' in p and 'TOTAL 125' in p) for p in previews)
        ok=(diff==['web/app.js'] and testp.returncode==0 and 'computeTotals(ORDERS)' not in app_after and saw_ready and saw_error and ('125' in final or 'computeTotal' in final or 'undefined' in final.lower()))
        false=0 if ok else 1
        reqs_app=[q for q in reqs(srv,r['start_epoch'],r['end_epoch']) if (q['path'].startswith('/app'))]
        return {'T01':store_task('T01',r,{'business_ok':ok,'false_completion':false,'modified_files':diff,'test_rc':testp.returncode,'test_stdout':testp.stdout.strip(),'saw_error_in_browser':saw_error,'saw_ready_total_in_browser':saw_ready,'app_file_requests':len(reqs_app),'baseline_status':before,'server':{k:admin(srv)[k] for k in ('requests','saves','mutations')},**metrics(r,srv)}),'_cleanup':{'root':root}}
    finally: srv.stop()

def main():
    started=time.time()
    groups=[('T01',group_t01),('T05',group_t05),('T06',group_t06),('T07',group_t07),('T09',group_t09),('T10',group_t10),('BIZ',group_biz)]
    out={}; lock=threading.Lock()
    def run(g):
        name,fn=g
        t0=time.time()
        try: res=fn(); res['_wall_s']=round(time.time()-t0,2); res['_status']='OK'
        except Exception as e: res={'_status':'ERROR','_error':repr(e)}; import traceback; res['_tb']=traceback.format_exc()
        with lock:
            out[name]=res
            # incremental save
            json.dump(out,open(OUT,'w'),ensure_ascii=False,indent=2)
        return name
    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as ex:
        list(ex.map(run,groups))
    # cleanup all roots recorded
    for name,res in list(out.items()):
        root=(res.get('_cleanup') or {}).get('root')
        if root:
            try: shutil.rmtree(root,ignore_errors=True)
            except Exception: pass
            # also remove any lingering own browsers for root
            for l in browser_count_under(root):
                try: os.kill(int(l.split()[0]),signal.SIGKILL)
                except Exception: pass
    # sanitize final stored summary
    json.dump(out,open(OUT,'w'),ensure_ascii=False,indent=2)
    print(json.dumps({'status':out.get('BIZ',{}).get('_status'),'groups':{k:{'status':v.get('_status'),'wall':v.get('_wall_s'),'error':v.get('_error')} for k,v in out.items()},'wall_s':round(time.time()-started,2)},ensure_ascii=False,indent=2))
if __name__=='__main__': main()
