// Offline structural checks and search smoke test. No HTTP requests.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import {createRequire} from 'node:module';
import {fileURLToPath} from 'node:url';
const root=path.resolve(process.argv[2]||fileURLToPath(new URL('../../',import.meta.url)));
const require=createRequire(path.join(root,'test-tools/package.json'));
const Ajv=require('ajv/dist/2020');
const ajv=new Ajv({strict:false,validateFormats:false});
const dir=path.join(root,'docs/developer');
const read=f=>fs.readFileSync(path.join(dir,f),'utf8');
const json=f=>JSON.parse(read(f));
const c=json('agent.json');
assert.equal(new Set(c.methods.map(x=>x.method)).size,c.methods.length);
for(const [prefix,field,n] of [['','gui',c.gui_methods],['service-','service',c.service_methods]]){
  const doc=json(prefix+'openapi.json');
  assert.match(doc.openapi,/^3\.1\./);
  assert.equal(doc.info.version,c.version);
  const schema=json(prefix+'invoke.schema.json');
  const request=ajv.compile(schema);
  const response=ajv.compile(json(prefix+'response.schema.json'));
  assert.equal(schema.oneOf.length,n);
  const post=doc.paths['/v1/invoke'].post;
  assert.deepEqual(post.requestBody.content['application/json'].schema.oneOf,schema.oneOf);
  assert(!request({method:'not.a.real.method'}));
  assert(!request({method:'system.version',params:42}));
  assert(!response({ok:true}));
  assert(response({ok:true,data:{}}));
  assert.equal(c.methods.filter(x=>x[field]).length,n);
  for(const m of c.methods){
    assert.equal(schema.oneOf.some(x=>x.properties.method.const===m.method),m[field],m.method);
    assert(m.input && m.returns && m.title,m.method);
  }
  if(field==='gui'){
    assert(request({method:'system.version',params:{}}));
    assert(request({method:'serial.plot',params:{view_id:1,scope:'range',first_line:1,last_line:10}}));
    assert(!request({method:'serial.plot',params:{view_id:1,scope:'range'}}));
    assert(!request({method:'serial.plot',params:{view_id:1,scope:'all',fields:Array(9).fill({name:'V',rule:'key:V'})}}));
  }else{
    assert(!request({method:'device.lease.acquire',params:{resource:'demo',ttl_s:3601}}));
    assert(request({method:'device.lease.acquire',params:{resource:'demo',ttl_s:30}}));
  }
  console.log(field,n,'method branches and envelope schemas OK');
}
const call=ajv.compile(json('mcp-tools.schema.json'));
for(const t of c.tools){
  assert(call({name:t.name,arguments:t.example}),t.name+' invalid example '+JSON.stringify(call.errors?.slice(0,2)));
}
assert(!call({name:'not.a.real.tool',arguments:{}}));
const html=read('index.html');
for(const [,link] of html.matchAll(/href="([^"]+)"/g))assert(fs.existsSync(path.join(dir,link)),link);
const elements={};
const element=()=>({children:[],dataset:{},classList:{toggle(){}},value:'',append(n){this.children.push(n)},
  replaceChildren(){this.children=[]},querySelector(){return null}});
const document={getElementById:id=>elements[id]??=element(),createElement:element};
const location={hash:'#system.version'};
vm.runInNewContext(html.split('<script>')[1].split('</script>')[0],{document,location,window:{},matchMedia:()=>({matches:false})},{timeout:5000});
assert.equal(elements.list.children.length,c.methods.length+c.tools.length+Object.keys(c.errors).length);
for(const id of ['system.version','wiparse_catalog',Object.keys(c.errors)[0],'not-a-real-result']){
  elements.q.value=id;elements.q.oninput();
  const button=elements.list.children.find(x=>x.dataset.id===id);
  if(id==='not-a-real-result'){assert.equal(elements.list.children.length,0);continue}
  assert(button,id);button.onclick();assert.equal(location.hash,id);
}
console.log(c.tools.length,'MCP examples and offline search OK');
