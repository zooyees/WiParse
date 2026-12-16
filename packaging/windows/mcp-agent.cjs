// Each client keeps its own stdio. Never reconnect or replay an in-flight request.
const fs=require('node:fs'),path=require('node:path'),net=require('node:net');
const root=path.dirname(__dirname);
process.env.WIPARSE_MCP_READ_ONLY='1';
function standalone(){
  const {pathToFileURL}=require('node:url');
  import(pathToFileURL(path.join(root,'mcp/wiparse/dist/index.js'))).catch(()=>process.exit(1));
}
function start(){
  let info;
  try{
    const url=new URL(process.env.WIPARSE_URL || 'http://127.0.0.1:7878');
    if(url.origin!=='http://127.0.0.1:'+url.port)return standalone();
    info=JSON.parse(fs.readFileSync(path.join(root,'automation-data','mcp-'+url.port+'.json')));
    if(![info.id,info.token].every(x=>typeof x==='string'&&/^[0-9a-f]{64}$/.test(x)))return standalone();
  }catch{return standalone()}
  const conn=net.connect('\\\\.\\pipe\\WiParse-'+info.id);
  let active=false,reply='';
  conn.setTimeout(2500,()=>conn.destroy());
  conn.once('connect',()=>conn.write(info.token));
  conn.on('error',()=>conn.destroy());
  conn.once('close',()=>{ if(active)process.exit(0); else standalone(); });
  conn.on('data',function accept(buf){
    reply+=buf.toString();
    if(!'OK\n'.startsWith(reply))return conn.destroy();
    if(reply!=='OK\n')return;
    active=true;
    conn.removeListener('data',accept);
    conn.setTimeout(0);
    process.stdin.pipe(conn).pipe(process.stdout);
  });
}
start();
