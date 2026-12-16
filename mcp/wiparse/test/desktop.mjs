// Only launched by the isolated Rust desktop fixture.
import assert from 'node:assert/strict';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {Client} from '@modelcontextprotocol/sdk/client/index.js';
import {StdioClientTransport} from '@modelcontextprotocol/sdk/client/stdio.js';
const dir=process.argv[2];
assert(dir&&/^http:\/\/127\.0\.0\.1:\d+$/.test(process.env.WIPARSE_URL));
const transport=new StdioClientTransport({command:process.execPath,args:[fileURLToPath(new URL('../dist/index.js',import.meta.url))],env:{WIPARSE_URL:process.env.WIPARSE_URL},stderr:'inherit'});
const client=new Client({name:'desktop',version:'1'});
const call=async(name,args={},fail=false)=>{
 const result=await client.callTool({name:'wiparse_'+name,arguments:args});
 const text=result.content[0].text;
 assert.equal(!!result.isError,fail,JSON.stringify(args).slice(0,80)+' '+text.slice(0,350));
 return JSON.parse(text)[fail?'error':'data'];
};
const q=(method,params={},fail=false)=>call('query',{method,params},fail);
const a=(method,params={},fail=false)=>call('action',{method,params},fail);
async function poll(fn,ready){
 for(let i=0;i<140;i++){
  const data=await fn();if(ready(data))return data;
  await new Promise(r=>setTimeout(r,15));
 }
 throw Error('poll timeout');
}
try{
 await client.connect(transport);
 const all=[];
 let offset=0;
 do{
   const page=await call('catalog',{offset,limit:32});
   assert.equal(page.desktop_contract,1);
   all.push(...page.methods);offset=page.next_offset;
 }while(offset!=null);
 const blocked=all.filter(x=>!x.tool).map(x=>x.method).sort();
 console.log(JSON.stringify({unique:all.length,blocked,read:all.filter(x=>x.tool==='wiparse_query').length,actions:all.filter(x=>x.tool==='wiparse_action').length}));
 assert.deepEqual(blocked,['scope.shot','scope.wave','wave.export']);
 const timings=[];
 for(let i=0;i<100;i++){const start=performance.now();await call('brief');timings.push(performance.now()-start);}
 timings.sort((a,b)=>a-b);
 console.log(JSON.stringify({desktop_brief:100,p50_ms:timings[49],p95_ms:timings[94]}));
 const {view_id}=await q('serial.view');
 assert(view_id);
 await a('serial.jump',{view_id:view_id+1,line:1},true);
 await a('serial.search',{view_id,query:'Vin'});
 await poll(()=>q('serial.view'),s=>!s.search_pending);
 await a('serial.jump',{view_id,line:2});
 const log=await q('log.analyze',{contains:['Vin'],samples:2});
 assert.equal(log.coverage.complete,true);
 const {plot_id}=await a('serial.plot',{view_id,scope:'range',first_line:2,last_line:4,fields:[{name:'Power',rule:'key:Power'}]});
 const plot=await poll(()=>q('serial.plot.status',{view_id,plot_id,channel:0}),s=>!s.pending);
 assert.deepEqual(plot.samples,[[2,1500],[4,800]]);
 console.log('serial scoped log, jump, search, range plot and mW OK');
 const {load_id}=await a('data.open',{path:path.join(dir,'samples.csv')});
 await poll(()=>q('data.open.status',{load_id}),s=>!s.pending);
 await q('data.open.status',{load_id:'stale'},true);
 const snap=await q('data.inspect');
 assert(snap.snapshot_id);
 const ext=await q('data.extract',{fields:['csv:2'],units:['mV'],retain_dataset:true});
 assert.equal(ext.records_scanned,50000);assert.equal(ext.dataset_archive,null);
 const shown=await a('data.present',{query_id:ext.query_id});
 assert.equal(shown.series,1);
 let stats=await q('data.statistics'),slices=1;
 while(stats.pending&&slices<60){stats=await q('data.statistics.next',{cursor:stats.cursor});slices++;}
 assert.equal(stats.series[0].sample_count,50000);assert.equal(stats.series[0].max,5009);
 console.log(JSON.stringify({data_samples:50000,slices}));
 await a('ui.wave.open',{path:path.join(dir,'wave.csv')});
 await poll(()=>q('wave.channels'),s=>s.channels.length>0);
 const measure=await q('wave.timing',{channel:0,threshold:2.5});
 assert.equal(measure.source_window.last_sample,999);
 const decode=await a('wave.decode',{kind:'uart',signal:0,baud:115200,threshold:2.5});
 const frames=await poll(()=>q('wave.decode.status',{generation:decode.generation}),s=>!s.pending);
 assert(Array.isArray(frames.frames));
 console.log('wave timing 1000 samples and UART completion OK');
 const report=await q('report.read',{limit:1});
 assert(report.next_cursor);
 const second=await q('report.read',{cursor:report.next_cursor,limit:1});
 assert.equal(second.lines[0].line,2);
 await q('report.inspect');
 const search=await q('report.search',{contains:'Vin'});
 assert.equal(search.coverage.complete,true);
 await q('report.read',{report_id:'report-0000000000000000'},true);
 await q('testing.cases');await q('testing.status');await q('instrument.overview');
 await q('calc.evaluate',{card:'lc',fields:{inductance_h:1e-6,capacitance_f:1e-9}});
 const events=await q('events.page');assert(events.epoch);
 await q('events.page',{epoch:events.epoch,since_seq:events.next_seq});
 await q('events.page',{epoch:"stale"},true);
 await q('agent.tasks');
 const browser=await fetch(process.env.WIPARSE_URL+"/v1/invoke",{method:'POST',headers:{Origin:"http://localhost"},body:JSON.stringify({method:"report.read"})});
 assert.equal(browser.status,403);await browser.text();
 console.log('report cursor + search, testing, inventory, calculator, events and journal OK');
}finally{await client.close();}
