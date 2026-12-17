// Node 18+. Read-only stdio discovery, no shell commands and no device enumeration.
import {createRequire} from 'node:module';
import {fileURLToPath} from 'node:url';
const main=fileURLToPath(new URL('../../../mcp/wiparse/dist/index.js',import.meta.url));
const load=createRequire(main);
const {Client}=load('@modelcontextprotocol/sdk/client/index.js');
const {StdioClientTransport}=load('@modelcontextprotocol/sdk/client/stdio.js');
const port=Number(process.argv[2]||7878);
if(!Number.isInteger(port)||port<1||port>65535)throw Error('Invalid port');
const client=new Client({name:'reference-check',version:'1.0.0'});
const transport=new StdioClientTransport({command:process.execPath,args:[main],
  env:{WIPARSE_URL:'http://127.0.0.1:'+port,WIPARSE_MCP_READ_ONLY:'1'}});
try {
  await client.connect(transport);
  const {tools}=await client.listTools();
  const methods=new Set();
  let offset=0,total;
  do {
    const reply=await client.callTool({name:'wiparse_catalog',arguments:{offset,limit:32}});
    const result=JSON.parse(reply.content[0].text);
    if(!result.ok||!result.data.read_only)throw Error(result.error?.message||'Read-only mode required');
    const page=result.data;
    total??=page.total;
    if(total!==page.total||page.offset!==offset)throw Error('Catalog changed');
    for(const {method} of page.methods)methods.add(method);
    if(page.next_offset!=null&&page.next_offset<=offset)throw Error('Invalid cursor');
    offset=page.next_offset;
  }while(offset!=null);
  if(methods.size!==total)throw Error('Incomplete catalog');
  console.log(JSON.stringify({tools:tools.length,methods:total,readonly:true}));
}finally{await client.close()}
