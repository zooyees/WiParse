import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import http from 'node:http';
import {createHash} from 'node:crypto';
import {spawn} from 'node:child_process';
import {fileURLToPath} from 'node:url';
const root=fileURLToPath(new URL('../..',import.meta.url));
test('GUI exact run, same stamp conflict and retained report',async t=>{
 const data=process.env.WIPARSE_SMOKE_DATA;
 if(!data){t.skip('explicit isolated data root and local CLI required');return;}
 fs.mkdirSync(data);
 const manifest=path.join(root,'test-tools/plugins/example-smoke/plugin.json');
 const sha=createHash('sha256').update(fs.readFileSync(manifest)).digest('hex');
 const server=http.createServer((req,res)=>{res.setHeader('Content-Type','application/json');res.end(JSON.stringify({ok:true,version:'1.2.6',data:{version:'1.2.6'}}));});
 await new Promise(r=>server.listen(0,'127.0.0.1',r));t.after(()=>server.close());
 const host='cd284865-7eba-44dd-85c6-b17303fb643c',stamp='20261213_143758_125_cd284865';
 const launch=(id)=>new Promise((resolve,reject)=>{
  const child=spawn(process.execPath,[path.join(root,'test-tools/runner.mjs'),'--stamp',stamp,'--plugin','example-smoke','--expected-manifest',manifest,sha,'--lifecycle','run','--project','default','--data-root',data,'--cli',path.join(root,'target/debug/wiparse.exe'),'--url','http://127.0.0.1:'+server.address().port,'--','--check_api','false'],{windowsHide:true,env:{...process.env,WIPARSE_HOST_RUN_ID:id,WIPARSE_TEST_ID:'ExampleSmoke'}});
  let output='';child.stdout.on('data',b=>output+=b);child.stderr.on('data',b=>output+=b);child.on('error',reject);child.on('close',code=>resolve({code,output}));
 });
 const r=await launch(host);assert.equal(r.code,0,r.output);
 const dir=path.join(data,'projects/default/tests/ExampleSmoke/runs',stamp);
 const file=path.join(dir,'run.json'),before=fs.readFileSync(file,'utf8'),doc=JSON.parse(before);
 assert.equal(doc.test_id,'ExampleSmoke');assert.equal(doc.host_run_id,host);
 assert.ok(doc.artifacts.items.some(i=>i.relative_path.endsWith('.md')&&fs.existsSync(path.join(dir,i.relative_path))));
 const second=await launch('dd284865-7eba-44dd-85c6-b17303fb643c');
 assert.notEqual(second.code,0);assert.match(second.output,/RUN.STAMP_CONFLICT/);assert.equal(fs.readFileSync(file,'utf8'),before);
 console.log('host',doc.host_run_id,'stamp',doc.stamp,'files',doc.artifacts.items.map(i=>i.relative_path));
});
