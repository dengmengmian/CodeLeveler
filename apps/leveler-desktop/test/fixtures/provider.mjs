// Test-only provider. Auxiliary calls and agent turns are distinct.
import {createServer} from 'node:http';
export async function provider(){
 const requests=[],errors=[],held=new Set();
 const server=createServer(async(request,response)=>{
  try{
   if(request.method==='GET'&&request.url==='/models'){
    response.writeHead(200,{'content-type':'application/json'});
    response.end(JSON.stringify({object:'list',data:[]}));
    return;
   }
   let text='';for await(const part of request)text+=part;const body=JSON.parse(text);
   const names=(body.tools??[]).map(tool=>tool.function?.name);const userText=(body.messages??[]).filter(m=>m.role==='user').map(m=>typeof m.content==='string'?m.content:JSON.stringify(m.content)).join('\n');requests.push({names,roles:(body.messages??[]).map(m=>m.role),user_text:userText});
   if(names.length===0){response.writeHead(200,{'content-type':'application/json'});response.end(JSON.stringify({id:'fixture-auxiliary',object:'chat.completion',created:1,model:'fixture-model',choices:[{index:0,message:{role:'assistant',content:'Fixture auxiliary response.'},finish_reason:'stop'}]}));return;}
   if(userText.includes('fixture-turn-hold')){
    response.writeHead(200,{'content-type':'text/event-stream'});
    const chunk=content=>({id:'fixture-turn',object:'chat.completion.chunk',created:1,model:'fixture-model',choices:[{index:0,delta:{role:'assistant',content},finish_reason:null}]});
    if(userText.includes('fixture-turn-resume')){
     response.write('data: '+JSON.stringify(chunk('fixture-resumed-answer'))+'\n\n');
     response.write('data: '+JSON.stringify({id:'fixture-turn',object:'chat.completion.chunk',created:1,model:'fixture-model',choices:[{index:0,delta:{},finish_reason:'stop'}]})+'\n\n');response.end('data: [DONE]\n\n');
    }else{
     response.write('data: '+JSON.stringify(chunk('fixture-held-answer'))+'\n\n');held.add(response);response.once('close',()=>held.delete(response));
    }
    return;
   }
   const completed=(body.messages??[]).filter(message=>message.role==='tool').length;
   let delta,finish;
   if(completed===0){if(!names.includes('read_file'))throw new Error('Agent request does not expose read_file');delta={role:'assistant',tool_calls:[{index:0,id:'fixture-read',type:'function',function:{name:'read_file',arguments:JSON.stringify({path:'fixture.txt'})}}]};finish='tool_calls';
   // The interactions lane also proves interim narration is process prose;
   // a marker keeps every other fixture scenario unchanged.
   if(userText.includes('fixture-interactions')){response.writeHead(200,{'content-type':'text/event-stream'});const chunk=(d,f)=>({id:'fixture',object:'chat.completion.chunk',created:1,model:'fixture-model',choices:[{index:0,delta:d,finish_reason:f}]});response.write('data: '+JSON.stringify(chunk({role:'assistant',content:'fixture-interim-narration'},null))+'\n\n');response.write('data: '+JSON.stringify(chunk(delta,null))+'\n\n');response.write('data: '+JSON.stringify(chunk({},finish))+'\n\n');response.end('data: [DONE]\n\n');return;}}
   else if(completed===1){const name=names.includes('run_command')?'run_command':'shell_command';if(!names.includes(name))throw new Error('Agent request does not expose command tool');// A literal relative deletion inside the workspace auto-runs under Assisted;
// the glob is not a literal path and therefore exercises the real approval
// path this fixture exists to test. Windows uses the inline PowerShell form
// that the same classifier recognises.
   const win=process.platform==='win32';
   const args=name==='run_command'
     ? (win?{program:'powershell',args:['-NoProfile','-Command','Remove-Item -Recurse -Force scratch\\*']}:{program:'rm',args:['-rf','scratch/*']})
     : (win?{cmd:'powershell -NoProfile -Command "Remove-Item -Recurse -Force scratch\\*"'}:{cmd:'rm -rf scratch/*'});delta={role:'assistant',tool_calls:[{index:0,id:'fixture-consent',type:'function',function:{name,arguments:JSON.stringify(args)}}]};finish='tool_calls';}
   else {delta={role:'assistant',content:'fixture-interactions-complete'};finish='stop';}
   response.writeHead(200,{'content-type':'text/event-stream'});const chunk=(delta,finish_reason)=>({id:'fixture',object:'chat.completion.chunk',created:1,model:'fixture-model',choices:[{index:0,delta,finish_reason}]});response.write('data: '+JSON.stringify(chunk(delta,null))+'\n\n');response.write('data: '+JSON.stringify(chunk({},finish))+'\n\n');response.end('data: [DONE]\n\n');
  }catch(error){errors.push(error.message);response.writeHead(500,{'content-type':'application/json'});response.end(JSON.stringify({error:{message:error.message}}));}
 });
 await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
 return {baseURL:`http://127.0.0.1:${server.address().port}`,requests,errors,close:()=>new Promise(resolve=>{for(const response of held)response.destroy();server.close(resolve);})};
}
