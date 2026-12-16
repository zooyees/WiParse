// Windows-only local MCP host. No TCP listener and no shared action authority.
const net = require('node:net'), path = require('node:path'), fs = require('node:fs');
const {randomBytes} = require('node:crypto');
const {pathToFileURL} = require('node:url');
const root = path.dirname(__dirname);
const url = new URL(process.env.WIPARSE_URL);
if (url.hostname !== '127.0.0.1' || process.env.WIPARSE_MCP_READ_ONLY !== '1') process.exit(2);
const dir = path.join(root,'automation-data');
const state = path.join(dir,'mcp-'+url.port+'.json');
const id = randomBytes(32).toString('hex');
const pipe = '\\\\.\\pipe\\WiParse-'+id;
const token = randomBytes(32).toString('hex');
const tmp = state+'.'+id+'.tmp';
function exit(code) {
  try { if (JSON.parse(fs.readFileSync(state)).id === id) fs.unlinkSync(state); } catch {}
  try { fs.unlinkSync(tmp); } catch {}
  process.exit(code);
}
process.stdin.on('end',()=>exit(0)).on('error',()=>exit(1)).resume();
async function main(){
  fs.mkdirSync(dir,{recursive:true});
  const base = path.join(root,'mcp/wiparse/dist/server.js');
  const {createServer} = await import(pathToFileURL(base));
  const {StdioServerTransport} = require('node:module').createRequire(base)('@modelcontextprotocol/sdk/server/stdio.js');
  let ready = createServer();
  const host = net.createServer(socket=>{
    socket.on('error',()=>socket.destroy());
    socket.setTimeout(4000,()=>socket.destroy());
    let hello='';
    function auth(chunk) {
      hello+=chunk.toString('ascii');
      if(!token.startsWith(hello))return socket.destroy();
      if(hello!==token)return;
      socket.removeListener('data',auth);
      socket.setTimeout(0);
      const session=ready??createServer();
      ready=null;
      const transport=new StdioServerTransport(socket,socket);
      let partial=0;
      socket.on('data',buf=>{
        for(let i=0;i<buf.length;i++){
          if(buf[i]===10)partial=0;
          else if(++partial>4*1024*1024){socket.destroy();return;}
        }
        if(socket.writableLength>32*1024*1024) socket.destroy();
      });
      socket.once('close',()=>session.close().catch(()=>{}));
      session.connect(transport).then(()=>socket.write('OK\n'),()=>socket.destroy());
    }
    socket.on('data',auth);
  });
  host.maxConnections=16;
  host.on('error',()=>exit(1));
  host.listen(pipe,()=>{
    try{
      fs.writeFileSync(tmp,JSON.stringify({id,token,pid:process.pid,parent:process.ppid,readonly:true}),{flag:'wx'});
      fs.renameSync(tmp,state);
    }catch{exit(1)}
  });
}
main().catch(()=>exit(1));
