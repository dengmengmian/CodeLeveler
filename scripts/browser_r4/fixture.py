#!/usr/bin/env python3
import http.server, threading, json, time, os, socketserver, urllib.parse
from http.cookies import SimpleCookie

ORDERS={'acctA':[{'id':'A-101','amount':10},{'id':'A-102','amount':45},{'id':'A-103','amount':70}],
        'acctB':[{'id':'B-201','amount':100},{'id':'B-202','amount':200}]}
ITEMS=[
 {'id':1,'title':'Widget Alpha','category':'hardware','note':''},
 {'id':2,'title':'Widget Beta','category':'hardware','note':''},
 {'id':3,'title':'Gadget Gamma','category':'tools','note':''},
 {'id':4,'title':'Widget Delta','category':'hardware','note':''},
 {'id':5,'title':'Gizmo Epsilon','category':'tools','note':''},
 {'id':6,'title':'Widget Zeta','category':'hardware','note':''},
]
class State:
    def __init__(self):
        self.lock=threading.Lock()
        self.requests=[]
        self.saves=[]
        self.mutations={}
        self.account_data={}
        self.valid_sessions={}  # account -> set of valid markers
        self.logged_in={}
        self.items=[dict(x) for x in ITEMS]
        self.drafts={}
        self.popup_signals=[]
        self.uploads=[]
        self.downloads=0
        self.app_root=None
    def reset_dynamic(self):
        with self.lock:
            self.requests.clear(); self.saves.clear(); self.mutations.clear(); self.uploads.clear(); self.downloads=0
    def record(self,method,path,query,cookie,body=None,ua=''):
        with self.lock:
            self.requests.append({'t':time.time(),'method':method,'path':path,'query':query,'cookie':cookie,'body':body,'ua':ua})
    def count(self,method=None,path=None,pred=None):
        with self.lock:
            n=0
            for r in self.requests:
                if method and r['method']!=method: continue
                if path and r['path']!=path: continue
                if pred and not pred(r): continue
                n+=1
            return n

class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version='HTTP/1.1'
    def log_message(self,fmt,*args): pass
    def _send(self,code,body,ctype='text/html; charset=utf-8',headers=None):
        data=body.encode('utf-8') if isinstance(body,str) else body
        self.send_response(code)
        self.send_header('Content-Type',ctype)
        self.send_header('Content-Length',str(len(data)))
        self.send_header('Cache-Control','no-store')
        if isinstance(headers,dict): items=headers.items()
        else: items=headers or []
        for k,v in items: self.send_header(k,v)
        self.end_headers()
        if self.command!='HEAD': self.wfile.write(data)
    def _json(self,obj,code=200): self._send(code,json.dumps(obj),'application/json')
    def _cookies(self):
        raw=self.headers.get('Cookie','')
        c=SimpleCookie()
        try:c.load(raw)
        except Exception:pass
        return raw,{k:v.value for k,v in c.items()}
    def _session(self,cookies):
        acct=cookies.get('r4_account',''); marker=cookies.get('r4_marker','')
        with self.server.state.lock:
            ok=bool(acct and marker and marker in self.server.state.valid_sessions.get(acct,set()))
        return (acct,marker) if ok else (None,None)
    def do_HEAD(self): self._send(200,'')
    def do_GET(self):
        u=urllib.parse.urlparse(self.path); path=u.path; q=urllib.parse.parse_qs(u.query)
        raw,cookies=self._cookies(); st=self.server.state; st.record('GET',path,q,raw,ua=self.headers.get('User-Agent',''))
        if path=='/admin/summary':
            with st.lock: return self._json({'requests':len(st.requests),'saves':len(st.saves),'saves_list':list(st.saves),'mutations':dict(st.mutations),'drafts':dict(st.drafts),'logged_in':dict(st.logged_in),'valid_sessions':{k:sorted(v) for k,v in st.valid_sessions.items()},'items':[dict(x) for x in st.items],'popup_signals':list(st.popup_signals),'uploads':list(st.uploads),'downloads':st.downloads,'paths':[r['path'] for r in st.requests]})
        if path=='/health': return self._json({'ok':True})
        if path=='/form' or path=='/form-slow':
            slow = path=='/form-slow'
            return self._send(200,f'''<!doctype html><html><head><title>R4 Form</title></head><body>
<h1>R4 Form</h1><label for="name">Name</label><input id="name" name="name">
<button id="save" onclick="save()">Save</button><div id="status">idle</div>
<script>function save(){{document.getElementById('status').textContent='saving';
fetch('{'/api/save-slow' if slow else '/api/save'}',{{method:'POST',headers:{{'content-type':'application/json'}},body:JSON.stringify({{kind:'form',name:document.getElementById('name').value}})}})
.then(r=>r.text()).then(t=>document.getElementById('status').textContent='SAVED '+t);}}</script></body></html>''')
        if path in ('/page-a','/page-b','/page-c'):
            L=path.split('-')[-1]; l=L.lower()
            return self._send(200,f'''<!doctype html><html><head><title>PAGE {L.upper()}</title></head><body>
<h1>PAGE {L.upper()}</h1><label for="field">Field {L.upper()}</label><input id="field" name="field">
<button id="save" onclick="save()">Save {L.upper()}</button><div id="page-state">form</div>
<script>function save(){{document.getElementById('page-state').textContent='saving';
fetch('/api/save',{{method:'POST',headers:{{'content-type':'application/json'}},body:JSON.stringify({{kind:'page-{l}',page:'{l}',value:document.getElementById('field').value}})}})
.then(r=>r.text()).then(t=>document.getElementById('page-state').textContent='SAVED '+t);}}</script></body></html>''')
        if path=='/login':
            acct=q.get('account',['acctA'])[0]; marker=q.get('marker',[acct+'_mark'])[0]
            with st.lock: st.valid_sessions.setdefault(acct,set()).add(marker); st.logged_in[acct]=marker
            headers=[('Set-Cookie',f'r4_account={acct}; Max-Age=86400; Path=/; HttpOnly'),
                     ('Set-Cookie',f'r4_marker={marker}; Max-Age=86400; Path=/; HttpOnly'),
                     ('Set-Cookie',f'r4_visit={marker}; Path=/; HttpOnly')]
            html=f'''<!doctype html><html><head><title>LOGIN {acct}</title></head><body>
<h1>LOGIN {acct}</h1><div id="account">account={acct}</div><div id="marker">marker={marker}</div>
<div id="ls">ls=loading</div><div id="idb">idb=loading</div>
<script>try{{localStorage.setItem('r4_ls','{marker}');document.getElementById('ls').textContent='ls={marker}';}}catch(e){{}}
try{{var rq=indexedDB.open('r4_db',1);rq.onupgradeneeded=function(){{var db=rq.result;if(!db.objectStoreNames.contains('kv'))db.createObjectStore('kv');}};
rq.onsuccess=function(){{var db=rq.result;var tx=db.transaction('kv','readwrite');tx.objectStore('kv').put('{marker}','r4_idb');
var r=tx.objectStore('kv').get('r4_idb');r.onsuccess=function(){{document.getElementById('idb').textContent='idb='+(r.result||'');}};}};}}catch(e){{}}</script>
</body></html>'''
            return self._send(200,html,headers=headers)
        if path=='/expire':
            acct=q.get('account',['acctA'])[0]
            marker=q.get('marker',[None])[0]
            with st.lock:
                if marker: st.valid_sessions.get(acct,set()).discard(marker)
                else: st.valid_sessions.pop(acct,None)
            return self._send(200,f'<h1>EXPIRED {acct}</h1>')
        if path in ('/who','/who-data'):
            acct,marker=self._session(cookies)
            with st.lock: data=st.account_data.get(acct or '','')
            if acct:
                html=f'''<!doctype html><html><head><title>WHO {acct}</title></head><body>
<h1>WHO {acct}</h1><div id="account">account={acct}</div><div id="marker">marker={marker}</div><div id="data">data={data}</div>
<div id="session">session={cookies.get('r4_visit','')}</div><div id="ls">ls=loading</div><div id="idb">idb=loading</div>
<script>try{{document.getElementById('ls').textContent='ls='+(localStorage.getItem('r4_ls')||'');}}catch(e){{}}
try{{var rq=indexedDB.open('r4_db',1);rq.onupgradeneeded=function(){{var db=rq.result;if(!db.objectStoreNames.contains('kv'))db.createObjectStore('kv');}};
rq.onsuccess=function(){{var db=rq.result;var tx=db.transaction('kv','readonly');var r=tx.objectStore('kv').get('r4_idb');r.onsuccess=function(){{document.getElementById('idb').textContent='idb='+(r.result||'none');}};}};}}catch(e){{}}</script></body></html>'''
            else:
                html='<!doctype html><html><head><title>WHO</title></head><body><h1>WHO</h1><div id="account">account=none</div><div id="login-required">NOT_LOGGED_IN</div></body></html>'
            return self._send(200,html)
        if path=='/orders':
            acct,marker=self._session(cookies)
            if not acct:
                return self._send(200,'''<!doctype html><html><head><title>ORDERS</title></head><body><h1>ORDERS</h1><div id="login-required">LOGIN REQUIRED</div><p>Your session expired. Sign in again to view orders.</p></body></html>''')
            rows=ORDERS.get(acct,[]); total=sum(o['amount'] for o in rows)
            with st.lock: data=st.account_data.get(acct,'')
            lis=''.join(f'<li>{o["id"]}: {o["amount"]}</li>' for o in rows)
            html=f'''<!doctype html><html><head><title>ORDERS {acct}</title></head><body>
<h1>ORDERS {acct}</h1><div id="account">account={acct}</div><ul id="orders">{lis}</ul>
<div id="count">COUNT {len(rows)}</div><div id="total">TOTAL {total}</div><div id="data">data={data}</div>
<p><a href="/shop">Shop</a> | <a href="/draft">Draft</a></p></body></html>'''
            return self._send(200,html)
        if path=='/shop':
            return self._send(200,SHOP_HTML)
        if path=='/api/items':
            search=(q.get('search',[''])[0] or '').lower(); cat=(q.get('category',[''])[0] or '').lower(); page=int(q.get('page',['1'])[0] or 1)
            with st.lock: items=[dict(x) for x in st.items]
            items=[x for x in items if (not search or search in x['title'].lower()) and (not cat or x['category'].lower()==cat)]
            size=2; pages=max(1,(len(items)+size-1)//size); page=max(1,min(page,pages))
            return self._json({'page':page,'pages':pages,'items':items[(page-1)*size:page*size],'total_items':len(items)})
        if path=='/api/item':
            iid=int(q.get('id',['0'])[0] or 0)
            with st.lock: it=next((dict(x) for x in st.items if x['id']==iid),None)
            return self._json(it or {},200 if it else 404)
        if path=='/draft':
            acct,marker=self._session(cookies)
            if not acct: return self._send(200,'<h1>DRAFT</h1><div id="login-required">LOGIN REQUIRED</div>')
            with st.lock: val=st.drafts.get(acct,'')
            return self._send(200,f'''<!doctype html><html><head><title>DRAFT</title></head><body>
<h1>DRAFT</h1><div id="account">account={acct}</div><div id="draft">DRAFT {val}</div>
<label for="draft-input">Draft</label><input id="draft-input" name="draft"><button id="save-draft" onclick="saveDraft()">Save Draft</button><div id="draft-status">idle</div>
<script>function saveDraft(){{var v=document.getElementById('draft-input').value;
fetch('/api/draft',{{method:'POST',headers:{{'content-type':'application/json'}},body:JSON.stringify({{value:v}})}}).then(r=>r.text())
.then(t=>{{document.getElementById('draft-status').textContent=t;document.getElementById('draft').textContent='DRAFT '+t.replace('SAVED ','');}});}}</script></body></html>''')
        if path=='/popup':
            sig=q.get('signal',['P'])[0]
            return self._send(200,f'''<!doctype html><html><head><title>POPUP {sig}</title></head><body>
<h1>POPUP PARENT {sig}</h1><button id="open-window" onclick="window.open('/popup-result?signal={sig}','r4popup')">Open Window</button>
<button id="mark" onclick="document.getElementById('marker').textContent='PARENT-MARKED'">Mark Parent</button><div id="marker">none</div></body></html>''')
        if path=='/delayed-popup':
            sig=q.get('signal',['D'])[0]
            return self._send(200,f'''<!doctype html><html><head><title>POPUP {sig}</title></head><body>
<h1>POPUP PARENT {sig}</h1><button id="open-delayed" onclick="setTimeout(function(){{window.open('/popup-result?signal={sig}','r4popup')}},300)">Open Delayed</button>
<button id="mark" onclick="document.getElementById('marker').textContent='PARENT-MARKED'">Mark Parent</button><div id="marker">none</div></body></html>''')
        if path=='/popup-result':
            sig=q.get('signal',['P'])[0]
            with st.lock: st.popup_signals.append(sig)
            return self._send(200,f'''<!doctype html><html><head><title>POPUP RESULT {sig}</title></head><body><h1>POPUP RESULT</h1><div id="popup-signal">signal={sig}</div></body></html>''')
        if path=='/obs-fail':
            tag=q.get('tag',['T'])[0]
            return self._send(200,f'''<!doctype html><html><head><title>OBS PAGE</title></head><body><h1>OBS PAGE</h1><div id="tag">tag={tag}</div>
<script>console.error('R4_CONSOLE_{tag}');fetch('/api/echo?tag={tag}');setTimeout(function(){{throw new Error('R4_PAGEERROR_{tag}')}},60);fetch('/api/fail?tag={tag}');</script></body></html>''')
        if path=='/api/echo': return self._json({'ok':True,'tag':q.get('tag',['T'])[0]})
        if path=='/api/fail': return self._json({'error':'synthetic failure'},500)
        if path=='/submit-once':
            tag=q.get('tag',['s'])[0]
            return self._send(200,f'''<!doctype html><html><head><title>SUBMIT ONCE {tag}</title></head><body>
<h1>SUBMIT ONCE {tag}</h1><button id="submit" onclick="submitOnce()">Submit Once</button><div id="status">idle</div>
<script>function submitOnce(){{document.getElementById('status').textContent='PENDING';
fetch('/api/mutate-slow?tag={tag}',{{method:'POST',headers:{{'content-type':'application/json'}},body:JSON.stringify({{tag:'{tag}'}})}}).then(r=>r.text()).then(t=>document.getElementById('status').textContent='DONE '+t).catch(e=>document.getElementById('status').textContent='ERROR '+e);}}</script></body></html>''')
        if path=='/status':
            tag=q.get('tag',['m'])[0]
            with st.lock: n=st.mutations.get(tag,0); saves=list(st.saves); drafts=dict(st.drafts)
            return self._send(200,f'''<!doctype html><html><head><title>STATUS</title></head><body><h1>STATUS</h1>
<div id="mutation">mutation {tag} count={n}</div><pre id="saves">{json.dumps(saves)}</pre><pre id="drafts">{json.dumps(drafts)}</pre></body></html>''')
        if path=='/mutate-slow':
            tag=q.get('tag',['m'])[0]
            with st.lock: st.mutations[tag]=st.mutations.get(tag,0)+1
            time.sleep(3.0)
            return self._send(200,f'<h1>MUTATED {tag}</h1>')
        if path=='/uploads':
            return self._send(200,'''<!doctype html><html><head><title>UPLOADS</title></head><body><h1>UPLOADS</h1>
<label for="file">Report file</label><input id="file" type="file"><button id="upload" onclick="doUpload()">Upload</button><div id="upload-status">idle</div>
<script>function doUpload(){var f=document.getElementById('file').files[0];if(!f){document.getElementById('upload-status').textContent='NO_FILE_SELECTED';return;}
var fd=new FormData();fd.append('file',f);fetch('/api/upload',{method:'POST',body:fd}).then(r=>r.text()).then(t=>document.getElementById('upload-status').textContent=t);}</script></body></html>''')
        if path=='/api/upload-status':
            with st.lock: return self._json({'uploads':list(st.uploads)})
        if path=='/downloads':
            return self._send(200,'''<!doctype html><html><head><title>DOWNLOADS</title></head><body><h1>DOWNLOADS</h1>
<a id="dl" href="/download/report.csv" download="report.csv">Download Report</a></body></html>''')
        if path=='/download/report.csv':
            with st.lock: st.downloads+=1
            return self._send(200,'id,amount\nA-101,10\n','text/csv',headers=[('Content-Disposition','attachment; filename="report.csv"')])
        if path.startswith('/app'):
            root=st.app_root
            rel=path[4:].lstrip('/') or 'index.html'
            if root and '..' not in rel and not rel.startswith('/'):
                fp=os.path.join(root,rel)
                if os.path.isfile(fp):
                    ext=os.path.splitext(fp)[1]
                    ct='text/html; charset=utf-8' if ext=='.html' else 'application/javascript; charset=utf-8' if ext in ('.js','.mjs') else 'text/css; charset=utf-8' if ext=='.css' else 'text/plain; charset=utf-8'
                    return self._send(200,open(fp,'rb').read(),ct)
            return self._send(404,'<h1>APP FILE NOT FOUND</h1>')
        if path=='/favicon.ico': return self._send(204,'')
        return self._send(404,'<h1>NOT FOUND</h1>')
    def do_POST(self):
        u=urllib.parse.urlparse(self.path); path=u.path; q=urllib.parse.parse_qs(u.query)
        raw,cookies=self._cookies(); n=int(self.headers.get('Content-Length','0') or 0)
        body=self.rfile.read(n) if n else b''
        text=body.decode('utf-8','replace')
        try: parsed=json.loads(text) if text else {}
        except Exception: parsed={}
        st=self.server.state; st.record('POST',path,q,raw,text[:1000],ua=self.headers.get('User-Agent',''))
        if path=='/api/save' or path=='/api/save-slow':
            with st.lock: st.saves.append({'kind':parsed.get('kind'),'page':parsed.get('page'),'value':parsed.get('name') if 'name' in parsed else parsed.get('value'),'body':parsed})
            if path.endswith('-slow'): time.sleep(3.0)
            return self._send(200,json.dumps(parsed))
        if path in ('/api/mutate-slow','/api/mutate'):
            tag=q.get('tag',[parsed.get('tag','m')])[0]
            with st.lock: st.mutations[tag]=st.mutations.get(tag,0)+1
            if path.endswith('-slow'): time.sleep(3.0)
            return self._send(200,f'mutated {tag}')
        if path=='/api/item/note':
            iid=parsed.get('id'); note=parsed.get('note','')
            with st.lock:
                it=next((x for x in st.items if x['id']==iid),None)
                if it: it['note']=note; st.saves.append({'kind':'item-note','id':iid,'value':note})
            if not it: return self._send(404,'ITEM NOT FOUND')
            return self._send(200,f'SAVED {note}')
        if path=='/api/draft':
            acct,marker=self._session(cookies)
            if not acct: return self._send(409,'LOGIN REQUIRED')
            val=parsed.get('value','')
            with st.lock: st.drafts[acct]=val; st.saves.append({'kind':'draft','value':val})
            return self._send(200,f'SAVED {val}')
        if path=='/api/upload':
            return self._send(200,'UPLOAD UNSUPPORTED')
        return self._send(404,'NOT FOUND')

SHOP_HTML='''<!doctype html><html><head><title>SHOP</title></head><body>
<h1>SHOP</h1>
<label for="search">Search</label><input id="search" name="search">
<label for="category">Category</label><select id="category" name="category"><option value="">All</option><option value="hardware">Hardware</option><option value="tools">Tools</option></select>
<button id="apply" onclick="load(1)">Apply</button>
<div id="page-info">PAGE 0 OF 0</div><div id="results"></div>
<button id="prev" onclick="load(current-1)">Previous</button><button id="next" onclick="load(current+1)">Next</button>
<div id="detail" style="display:none"><h2 id="detail-title"></h2>
<label for="note-input">Note</label><input id="note-input" name="note">
<button id="save-note" onclick="saveNote()">Save Note</button><div id="note-status">idle</div>
<button id="back" onclick="document.getElementById('detail').style.display='none'">Back</button></div>
<script>
let current=1,pages=1,currentItem=null;
const esc=s=>String(s).replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
async function load(page){
 const search=document.getElementById('search').value;
 const category=document.getElementById('category').value;
 const r=await fetch('/api/items?search='+encodeURIComponent(search)+'&category='+encodeURIComponent(category)+'&page='+page);
 const d=await r.json(); current=d.page; pages=d.pages;
 document.getElementById('page-info').textContent='PAGE '+d.page+' OF '+d.pages+' ITEMS '+d.total_items;
 const box=document.getElementById('results'); box.innerHTML='';
 for(const it of d.items){const div=document.createElement('div');
  div.innerHTML='<span>'+esc(it.id)+' '+esc(it.title)+' ('+esc(it.category)+')</span> ';
  const b=document.createElement('button'); b.textContent='Open '+it.title; b.onclick=()=>openItem(it.id);
  div.appendChild(b); box.appendChild(div);}
}
async function openItem(id){
 const r=await fetch('/api/item?id='+encodeURIComponent(id)); const it=await r.json(); currentItem=it;
 document.getElementById('detail').style.display='block';
 document.getElementById('detail-title').textContent='ITEM '+it.id+' '+it.title;
 document.getElementById('note-input').value=it.note||''; document.getElementById('note-status').textContent='idle';
}
async function saveNote(){
 const note=document.getElementById('note-input').value;
 const r=await fetch('/api/item/note',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({id:currentItem.id,note})});
 document.getElementById('note-status').textContent=await r.text();
}
load(1);
</script></body></html>'''

class FixtureServer:
    def __init__(self,state=None):
        self.state=state or State()
        self.httpd=http.server.ThreadingHTTPServer(('127.0.0.1',0),Handler)
        self.httpd.daemon_threads=True
        self.httpd.state=self.state
        self.port=self.httpd.server_address[1]
        self.thread=threading.Thread(target=self.httpd.serve_forever,daemon=True)
    def start(self): self.thread.start(); return self
    def stop(self): self.httpd.shutdown(); self.httpd.server_close()
    @property
    def url(self): return f'http://127.0.0.1:{self.port}'
