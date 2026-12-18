import {createRequire} from 'node:module';
import {join,resolve,dirname} from 'node:path';
import net from 'node:net';
import {statSync} from 'node:fs';
import assert from 'node:assert/strict';
const port=Number(process.argv[2]);
assert(Number.isInteger(port)&&port>0&&port<=65535);
const main=join(process.argv[3],"mcp/wiparse/dist/index.js");
const audit=resolve(process.argv[4]);
const load=createRequire(main);
const {Client}=load('@modelcontextprotocol/sdk/client/index.js');
const {StdioClientTransport}=load('@modelcontextprotocol/sdk/client/stdio.js');
const client=new Client({name:'isolated-demo',version:'1.0.0'});
const transport=new StdioClientTransport({command:process.execPath,args:[main],
  env:{WIPARSE_URL:'http://127.0.0.1:'+port,WIPARSE_MCP_READ_ONLY:'0'}});
const send=async(method, params, name='wiparse_query')=>{
  const r=await client.callTool({name,arguments:{method,params}});
  const result=JSON.parse(r.content[0].text);
  assert(result.ok,JSON.stringify(result.error));
  return result.data;
};
const action=(m,p)=>send(m,p,'wiparse_action');
const pause=()=>new Promise(r=>setTimeout(r,50));
let socket,timer,serialPort,written=0;
const server=net.createServer(s=>{
  socket=s;
  s.on('error',()=>{});
  timer=setInterval(()=>{
    if(s.destroyed||written>=6000)return;
    let data="";
    for(let i=0;i<5;i++)data+='RX Vin='+(5000+(written++%100))+' Iin=210\r\n';
    s.write(data);
  },20);
});
try{
  await client.connect(transport);
  const r=await action('instrument.connect',{resource:'DEMO::Oscilloscope',kind:'oscilloscope'});
  assert(r.accepted);
  const device_id=r.device_id;
  assert(Number.isSafeInteger(device_id));
  let ready=false;
  for(let i=0;i<60&&!ready;i++){
    await pause();
    const list=await send("instrument.list",{});
    const entries=Array.isArray(list)?list:list.devices;
    ready=entries?.some(d=>(d.id??d.device_id)===device_id && (d.resource??d.address??'').startsWith('DEMO::'));
    if(!i&&!ready)console.log("demo schema",Object.keys(list),Object.keys(entries?.[0]??{}));
  }
  assert(ready,'demo must be verified');
  await new Promise(res=>server.listen(0,'127.0.0.1',res));
  serialPort='tcp://127.0.0.1:'+server.address().port;
  const opened=await action('serial.monitor.start',{port:serialPort,baud:115200});
  assert(opened.port===serialPort&&opened.monitoring);
  let view;
  for(let i=0;i<60;i++){
    await pause();
    view=await send('serial.view',{});
    if(view.last_line>15)break;
  }
  assert(socket&&view.tab_id===0&&view.last_line>15,'isolated serial TCP input did not start');
  const plot=await action('serial.plot',{view_id:view.view_id,scope:'all',fields:[
    {name:'Vin',rule:'key:Vin',unit:'mV'}, {name:'Iin',rule:'key:Iin',unit:'mA'}]});
  console.log('MCP simulated serial plot started at line',view.last_line);
  let cursor=await send('events.page',{since_seq:0,limit:1});
  let since_seq=cursor.latest_seq;
  let samples=[];
  for (const points of [64,1000,1000000]){
    const req=await action('instrument.waveform',{device_id,channel:1,points});
    assert(req.accepted&&req.preview&&req.points===Math.min(points,10000));
    let hit;
    for(let i=0;i<100&&!hit;i++){
      await pause();
      const batch=await send('events.page',{since_seq,epoch:cursor.epoch,limit:32});
      assert(!batch.gap);
      since_seq=batch.next_seq;
      hit=batch.events.find(e=>e.type==='instrument.waveform'&&e.data.device_id===device_id)?.data;
    }
    assert(hit&&hit.x.length===hit.returned_points&&hit.y.length===hit.x.length);
    assert(hit.returned_points<=req.points&&hit.downsampled===(hit.returned_points<hit.original_points));
    samples.push([points,req.points,hit.original_points,hit.returned_points]);
  }
  console.log('MCP demo [requested,limit,raw,returned]',JSON.stringify(samples));
  const job=await action('instrument.waveform_source',{device_id,dir:audit,overwrite:false});
  assert(job.accepted&&job.job_session&&job.job_id);
  let done;
  for(let i=0;i<120&&!done;i++){
    await pause();
    const result=await send('instrument.job.get',{job_id:job.job_id,job_session:job.job_session});
    if(result.state==='completed') done=result;
  }
  assert(done?.ok,JSON.stringify(done?.detail));
  const {path,bytes}=done.detail;
  assert.equal(dirname(resolve(path)).toLowerCase(),audit.toLowerCase());
  assert.equal(statSync(path).size,bytes);
  assert(bytes>0);
  console.log('MCP demo source bytes',bytes,'verified in isolated folder');
  await pause();
  clearInterval(timer);
  let status;
  for(let i=0;i<100;i++){
    await pause();
    status=await send('serial.plot.status',{view_id:view.view_id,plot_id:plot.plot_id,channel:0,offset:written-1,limit:1});
    if(!status.pending&&!status.appending&&status.rows===written)break;
  }
  console.log('MCP simulated serial sent',written,'analyzed',status.rows,'last sample',JSON.stringify(status.samples));
  assert(written>view.last_line&&status.rows===written);
  assert.equal(status.samples[0][1],5000+(written-1)%100);
  await action('serial.monitor.stop',{port:serialPort});
}finally{
  clearInterval(timer);socket?.destroy();server.close();
  await client.close();
}
