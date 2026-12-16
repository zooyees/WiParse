const fs = require('node:fs'), path = require('node:path'), assert=require('node:assert/strict');
const [root,profile,mode] = process.argv.slice(2);
const node=path.join(root,'runtime/node/node.exe');
const index=path.join(root,'mcp/wiparse/dist/index.js');
const slash=p=>p.replaceAll('\\','/');
const entry={command:slash(node),args:[slash(index)],env:{WIPARSE_URL:'http://127.0.0.1:7878'}};
const readonly={...entry,env:{...entry.env,WIPARSE_MCP_READ_ONLY:'1'}};
async function test(){
 const {execFileSync}=require('node:child_process');
 const probe=path.join(__dirname,'probe');
 const pluginList=execFileSync(node,[path.join(root,'test-tools/runner.mjs'),'--list','--json','--plugins-root',path.join(root,'test-tools/plugins'),'--data-root',probe,'--marketplace-dir',path.join(probe,'marketplace')],{encoding:'utf8',windowsHide:true,timeout:25000,maxBuffer:4194304});
 const items=JSON.parse(pluginList);
 const manifest=JSON.parse(fs.readFileSync(path.join(root,'release-manifest.json'),'utf8'));
 assert.equal(items.length,9);
 for(const p of manifest.plugins)assert.equal(items.filter(x=>x.id===p.id&&x.version===p.version&&!x.invalid).length,1);
 const load=require('node:module').createRequire(index);
 const {Client}=load('@modelcontextprotocol/sdk/client/index.js');
 const {StdioClientTransport}=load('@modelcontextprotocol/sdk/client/stdio.js');
 const client=new Client({name:'wiparse-installer',version:'1'});
 const timer=setTimeout(()=>process.exit(3),20000);
 try {
  await client.connect(new StdioClientTransport({...readonly,stderr:'inherit'}));
  const names=(await client.listTools()).tools.map(x=>x.name);
  for(const name of ['catalog','query','action','batch','ui','send','brief','report_pack','select','test'])assert(names.includes('wiparse_'+name));
  console.log('MCP stdio OK',names.length);
 }finally{await client.close();clearTimeout(timer)}
}
test().catch(()=>{console.error('MCP self-check failed');process.exitCode=1});
