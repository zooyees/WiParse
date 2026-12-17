// No GUI, device or network access. Feed the offline GUI contract to the real policy.
import {readFileSync} from "node:fs";
import {createRequire} from "node:module";
const req=createRequire(new URL("../../mcp/wiparse/package.json",import.meta.url));
const {Client}=req("@modelcontextprotocol/sdk/client/index.js");
const {InMemoryTransport}=req("@modelcontextprotocol/sdk/inMemory.js");
const contract=JSON.parse(readFileSync(0,"utf8"));
const caps=contract.capabilities;
const source=new URL("../../mcp/wiparse/dist/server.js",import.meta.url);
process.env.WIPARSE_URL="http://127.0.0.1:1";
process.env.WIPARSE_MCP_READ_ONLY=process.argv.includes("--readonly")?"1":"0";
globalThis.fetch=async (url,opts)=>{
  if(String(url)!=="http://127.0.0.1:1/v1/capabilities"||opts.body)throw Error("Unexpected API call");
  return Response.json({ok:true,cmd:"capabilities",data:caps});
};
const {createServer}=await import(source);
const server=createServer();
const client=new Client({name:"wiparse-reference",version:"1"});
const [a,b]=InMemoryTransport.createLinkedPair();
await server.connect(a);await client.connect(b);
try {
  const tools=(await client.listTools()).tools;
  const version=client.getServerVersion().version;
  const methods=[];
  let offset=0;
  do {
    const resp=await client.callTool({name:"wiparse_catalog",arguments:{offset,limit:32}});
    const result=JSON.parse(resp.content[0].text);
    if(!result.ok)throw Error(JSON.stringify(result.error));
    const {next_offset,methods:page}=result.data;
    methods.push(...page);
    if(next_offset!=null && next_offset<=offset) throw Error("Non-advancing catalog");
    offset=next_offset;
  } while(offset!=null);
  console.log(JSON.stringify({version,tools,methods}));
} finally {await client.close();await server.close()}
