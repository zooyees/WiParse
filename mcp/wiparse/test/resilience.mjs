import assert from 'node:assert/strict';
import http from 'node:http';
import {fileURLToPath} from 'node:url';
import {Client} from '@modelcontextprotocol/sdk/client/index.js';
import {StdioClientTransport} from '@modelcontextprotocol/sdk/client/stdio.js';
import {apiInvoke} from '../dist/http.js';
const requests=[];
let active=0,peak=0;
const mock=http.createServer(async(req,res)=>{
  let raw='';for await(const chunk of req)raw+=chunk;
  const {method,params}=raw?JSON.parse(raw):{method:req.url};
  requests.push(method);active++;peak=Math.max(peak,active);
  res.once('close',()=>active--);
  switch(params?.fault){
    case 'slow':await new Promise(r=>setTimeout(r,120));break;
    case 'page':res.end(JSON.stringify({ok:true,data:{offset:500,next_offset:null}}));return;
    case 'loop':res.end(JSON.stringify({ok:true,data:{offset:500,next_offset:500}}));return;
    case 'redirect':res.writeHead(307,{Location:'/sink'});res.end();return;
    case 'oversize':res.end('x'.repeat(5000));return;
    case 'corrupt':res.end('{');return;
    case 'mismatch':res.end(JSON.stringify({ok:true,cmd:"ui.state",data:{}}));return;
    case 'invalid':res.end('{}');return;
    case 'busy':res.writeHead(503);res.end(JSON.stringify({ok:false,error:{code:'BUSY',message:'busy'}}));return;
    case 'io':res.destroy();return;
  }
  const data=method==='/v1/capabilities'?{methods:[{method:"ui.state"},{method:"shell.exec"},{method:"instrument.command"}]}:{method,params};
  res.end(JSON.stringify({ok:true,data}));
});
await new Promise(r=>mock.listen(0,'127.0.0.1',r));
const base='http://127.0.0.1:'+mock.address().port;
async function session(readOnly,fn){
 const transport=new StdioClientTransport({command:process.execPath,args:[fileURLToPath(new URL('../dist/index.js',import.meta.url))],env:{WIPARSE_URL:base,WIPARSE_MCP_READ_ONLY:readOnly?'1':'0'},stderr:'inherit'});
 const client=new Client({name:'offline',version:'1'});
 try{
   await client.connect(transport);
   console.log(JSON.stringify({stage:'sdk-connected',readOnly,client:process.pid,server:transport.pid}));
   await fn(async(name,args={},error=false)=>{
      const reply=await client.callTool({name:'wiparse_'+name,arguments:args});
      assert.equal(!!reply.isError,error,reply.content[0].text.slice(0,300));
      return JSON.parse(reply.content[0].text);
   });
 }finally{
   await client.close();
   console.log(JSON.stringify({stage:'sdk-disconnected',readOnly}));
 }
}
try{
 await session(false,async call=>{
   const first=await call('catalog');
   assert.equal(first.data.methods[1].tool,null);
   await call('catalog',{filter:'ui'});
   assert.equal(requests.length,1);
   await call('query',{method:'shell.exec'},true);
   await call('action',{method:'wave.export'},true);
   await call('query',{method:'instrument.command'},true);
   await call('query',{method:'instrument.job.get',params:{job_id:1}},true);
   await call('ui',{op:'state',params:{result_file:'file'}},true);
   await call('batch',{calls:[{method:'ui.state'},{method:'serial.send'}]},true);
   assert.equal(requests.length,1);
   const t=[];
   for(let i=0;i<100;i++){
     const before=performance.now();await call('brief');t.push(performance.now()-before);
   }
   assert.deepEqual(requests.slice(1),Array(100).fill('log.brief'));
   t.sort((a,b)=>a-b);
   console.log(JSON.stringify({test:"stdio+loopback brief",requests:100,p50_ms:t[49],p95_ms:t[94],extra_health_calls:0}));
   const wave=(fault,fail)=>call('query',{method:'wave.session',params:{session_id:4,offset:500,fault}},fail);
   assert.equal((await wave('old',true)).error.code,'MCP.PAGING_UNSUPPORTED');
   assert.equal((await wave('loop',true)).error.code,'MCP.PAGING_UNSUPPORTED');
   assert.equal((await wave('page',false)).data.offset,500);
   const beforeInvalid=requests.length;
   await call('query',{method:'wave.session',params:{session_id:4,limit:10001}},true);
   assert.equal(requests.length,beforeInvalid);
   for(const fault of ['redirect','corrupt','mismatch','busy','invalid','io']){
      const n=requests.length;
      await call('action',{method:'serial.send',params:{fault}},true);
      assert.equal(requests.length,n+1);
   }
   console.log(JSON.stringify({stage:'paging-and-faults-ok'}));
   const batch=await call('batch',{calls:Array.from({length:8},(_,i)=>({method:'ui.state',params:{i,fault:i===2?'busy':'slow'}}))},true);
   assert.equal(batch.data.results[2].error.code,'BUSY');
   assert.equal(batch.data.results[7].data.params.i,7);
   assert(peak<=3);
 });
 await session(true,async call=>{
   const c=await call('catalog');
   assert.equal(c.data.read_only,true);assert.equal(c.data.methods[2].tool,null);
   await call('query',{method:'ui.state'});
   const n=requests.length;
   for(const [tool,args] of [['send',{hex:'FF'}],['ui',{op:'serial.clear'}],['select',{port:'COM3'}],['test',{action:'start',plan:{}}],['report_pack',{}],['action',{method:'serial.plot'}],['action',{method:'parse.file'}],['ui',{op:'project.list'}],['query',{method:'wave.session'}],['query',{method:'data.extract',params:{retain_dataset:true}}]]){
     assert.equal((await call(tool,args,true)).error.code,'MCP.READ_ONLY');
   }
   assert.equal(requests.length,n);
 });
 const n=requests.length;
 assert.equal((await apiInvoke('test.start',{fault:'slow'},base,30)).error.code,'MCP.TIMEOUT');
 assert.equal(requests.length,n+1);
 assert.equal((await apiInvoke('ui.state',{fault:'oversize'},base,500,undefined,4096)).error.code,'MCP.RESPONSE');
 const cancel=new AbortController();
 const read=apiInvoke('ui.state',{fault:'slow'},base,500,cancel.signal);cancel.abort();
 assert.equal((await read).error.code,'MCP.CANCELLED');
 assert.equal((await apiInvoke('ui.state',{x:'0'.repeat(4*1024*1024)},base)).error.code,'MCP.REQUEST_LIMIT');
 const results=await Promise.all(Array.from({length:16},()=>apiInvoke('ui.state',{fault:'slow'},base)));
 assert.equal(results.filter(v=>v.error?.code==='MCP.BUSY').length,8);
 assert.equal(results.filter(v=>v.ok).length,8);
 assert.equal((await apiInvoke("ui.state",{},base)).ok,true);
 console.log(JSON.stringify({ok:true,backend:"mock only",batch_peak_limit:3,inflight_limit:8,overload_rejected:8,readonly_writes:0,automatic_replay:0}));
}finally{
 const closed=new Promise(resolve=>mock.close(resolve));
 mock.closeAllConnections();
 await closed;
}
