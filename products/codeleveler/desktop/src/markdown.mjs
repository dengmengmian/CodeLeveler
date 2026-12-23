import {marked} from '../node_modules/marked/lib/marked.esm.js';
import {parseWikilinkInner} from './mindspace/store.mjs';

// Parse Markdown only. Model-authored HTML never reaches an HTML parser or sink;
// every rendered tag and attribute below is owned by this allowlisted DOM writer.
const entities={amp:'&',lt:'<',gt:'>',quot:'"',apos:"'",nbsp:'\u00a0'};
function decode(text){
 return String(text??'').replace(/&(#x[0-9a-f]+|#\d+|amp|lt|gt|quot|apos|nbsp);/gi,(raw,name)=>{
  if(!name.startsWith('#'))return entities[name.toLowerCase()]??raw;
  const code=name[1].toLowerCase()==='x'?parseInt(name.slice(2),16):parseInt(name.slice(1),10);
  return code>0&&code<=0x10ffff&&!(code>=0xd800&&code<=0xdfff)?String.fromCodePoint(code):'\ufffd';
 });
}
function httpDestination(href){
 try{const url=new URL(decode(href));return ['https:','http:'].includes(url.protocol)&&!url.username&&!url.password?url.href:null;}catch{return null;}
}
/** Workspace-relative file links only; never an absolute path or another scheme. */
function fileDestination(href){
 const decoded=decode(href).trim();
 if(!decoded||decoded.startsWith('#')||decoded.startsWith('/')||decoded.startsWith('//'))return null;
 if(/^[a-z][a-z0-9+.-]*:/i.test(decoded))return null;
 if(/\s/.test(decoded))return null;
 let path;
 try{path=decodeURIComponent(decoded);}catch{return null;}
 if(path.startsWith('/')||/^[a-z][a-z0-9+.-]*:/i.test(path)||/[\\\x00-\x1f]/.test(path)||/(^|\/)\.\.(\/|$)/.test(path))return null;
 if(!/\.[A-Za-z0-9]{1,8}(?:#L\d+(?:-L?\d+)?)?$/.test(decoded))return null;
 return decoded;
}
/** Render safe Markdown through a DOM allowlist. Navigation is an explicit caller callback.
 * @param {HTMLElement} container @param {string} text @param {{onLink?:(url:string)=>void,filePaths?:Set<string>,breaks?:boolean,onWikilink?:(link:{target:string,anchor:string,alias:string,raw:string})=>void}} [options] */
export function renderMarkdown(container,text,options={}){
 const document=container.ownerDocument;
 function node(tag){return document.createElement(tag);}
 function literal(parent,value){parent.append(document.createTextNode(String(value??'')));}
 function writeText(parent,value){
  const raw=String(value??'');
  if(!options.onWikilink||!raw.includes('[[')){literal(parent,raw);return;}
  const pattern=/\[\[([^\[\]\n]{1,240})\]\]/g;let last=0;let match;
  while((match=pattern.exec(raw))!==null){
   if(match.index>last)literal(parent,raw.slice(last,match.index));
   const link=parseWikilinkInner(match[1]);
   if(!link){literal(parent,match[0]);last=match.index+match[0].length;continue;}
   const button=node('button');button.type='button';button.className='markdown-link markdown-wikilink';
   button.dataset.wikilink=link.target;button.title=link.target;literal(button,link.alias);
   button.addEventListener('click',()=>options.onWikilink(link));
   parent.append(button);last=match.index+match[0].length;
  }
  if(last<raw.length)literal(parent,raw.slice(last));
 }
 function children(parent,tokens){for(const token of tokens??[])write(parent,token);}
 function inline(parent,token){children(parent,token.tokens??marked.Lexer.lexInline(token.text??''));}
 function write(parent,token){
  let element;
  switch(token.type){
   case 'space':case 'def':return;
   case 'heading':element=node(`h${Math.max(1,Math.min(6,token.depth))}`);inline(element,token);break;
   case 'paragraph':element=node('p');inline(element,token);break;
   case 'text':if(token.tokens){children(parent,token.tokens);}else writeText(parent,decode(token.text));return;
   case 'escape':literal(parent,decode(token.text));return;
   case 'strong':case 'em':case 'del':element=node(token.type);inline(element,token);break;
   case 'codespan':{
    const path=fileDestination(token.text);
    if(path&&options.filePaths?.has(path)){
     element=node(options.onLink?'button':'span');element.setAttribute('class','markdown-link markdown-file-link');element.setAttribute('title',path);literal(element,token.text);
     if(options.onLink){element.setAttribute('type','button');element.addEventListener('click',()=>options.onLink(path));}
    }else{element=node('code');literal(element,token.text);}break;
   }
   case 'code':{
    element=node('pre');const code=node('code');literal(code,token.text);element.append(code);break;
   }
   case 'br':element=node('br');break;
   case 'hr':element=node('hr');break;
   case 'blockquote':element=node('blockquote');children(element,token.tokens);break;
   case 'list':{
    element=node(token.ordered?'ol':'ul');
    if(token.ordered&&Number.isSafeInteger(token.start)&&token.start>1)element.setAttribute('start',String(token.start));
    for(const item of token.items){const li=node('li');if(item.task)literal(li,item.checked?'☑ ':'☐ ');children(li,item.tokens);element.append(li);}break;
   }
   case 'table':{
    const table=node('table');const head=node('thead'),body=node('tbody'),header=node('tr');
    for(const cell of token.header){const th=node('th');inline(th,cell);header.append(th);}head.append(header);
    for(const row of token.rows){const tr=node('tr');for(const cell of row){const td=node('td');inline(td,cell);tr.append(td);}body.append(tr);}table.append(head,body);
    element=node('div');element.className='markdown-table';element.append(table);break;
   }
   case 'link':{
    const href=httpDestination(token.href)??fileDestination(token.href);if(!href){inline(parent,token);return;}
    element=node(options.onLink?'button':'span');element.setAttribute('class',httpDestination(token.href)?'markdown-link':'markdown-link markdown-file-link');element.setAttribute('title',href);if(options.onLink){element.setAttribute('type','button');element.addEventListener('click',()=>options.onLink(href));}inline(element,token);break;
   }
   case 'image':{
    const src=fileDestination(token.href);
    if(!src){literal(parent,`[图片暂不支持：${decode(token.text)}]`);return;}
    element=node('span');element.setAttribute('class','markdown-image');element.setAttribute('data-src',src);element.setAttribute('data-alt',decode(token.text));
    literal(element,`[图片：${decode(token.text)}]`);
    options.onImage?.(element,src,decode(token.text));
    if(!options.onImage&&options.onLink)element.addEventListener('click',()=>options.onLink(src));
    break;
   }
   case 'html':literal(parent,token.raw??token.text);return;
   default:literal(parent,token.raw??token.text);return;
  }
  parent.append(element);
 }
 const fragment=document.createDocumentFragment();
 children(fragment,marked.lexer(String(text??''),{gfm:true,breaks:options.breaks===true}));
 container.replaceChildren(fragment);
}
