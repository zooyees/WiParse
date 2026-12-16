// User-level integrations. Do not reserialize unowned fields (comments, bigint, formatting).
const fs=require('node:fs'),path=require('node:path'),assert=require('node:assert/strict');
const {randomUUID,createHash}=require('node:crypto');
const {spawnSync}=require('node:child_process');
const [root,profile,client,mode,previous,expectedPath]=process.argv.slice(2);
const hash=x=>createHash('sha256').update(x).digest('hex');
const slash=s=>s.replaceAll('\\','/');
const conf={
 codex:path.join(process.env.CODEX_HOME||path.join(profile,'.codex'),'config.toml'),
 claude:process.env.CLAUDE_CONFIG_DIR?path.join(process.env.CLAUDE_CONFIG_DIR,'.claude.json'):path.join(profile,'.claude.json'),
 vscode:path.join(process.env.APPDATA,'Code/User/mcp.json'),
 cursor:path.join(profile,'.cursor/mcp.json')
};
const file=conf[client];
function entry(kind){
 const ro=kind.endsWith('readonly'), old=kind.startsWith('legacy');
 const env={WIPARSE_URL:'http://127.0.0.1:7878'};
 if(ro)env.WIPARSE_MCP_READ_ONLY='1';
 const script=ro&&!old?'scripts/mcp-agent.cjs':'mcp/wiparse/dist/index.js';
 return {...(client==='vscode'||client==='claude'?{type:'stdio'}:{}),
   command:slash(path.join(root,'runtime/node/node.exe')),args:[slash(path.join(root,script))],env};
}
function block(kind){
 const e=entry(kind);
 return ['# WiParse managed MCP begin','[mcp_servers.wiparse]',
  'command = '+JSON.stringify(e.command),'args = '+JSON.stringify(e.args),
  '[mcp_servers.wiparse.env]',...Object.entries(e.env).map(([k,v])=>k+' = '+JSON.stringify(v)),
  '# WiParse managed MCP end',''].join('\n');
}
function status(s){
 const r=spawnSync(path.join(__dirname,'check-codex.exe'),[],{input:s,windowsHide:true,timeout:5000});
 assert(r.status===0||r.status===3);
 return r.status;
}
function toml(s){
 let base=s;
 const nl=s.includes('\r\n')?'\r\n':'\n';
 const managed=k=>block(k).replaceAll('\n',nl);
 if(status(s)===3){
   assert(previous!=='skip');
   const segment=managed(previous);
   const at=s.indexOf(segment);
   assert(at>=0 && (!at||s[at-1]==='\n') && s.lastIndexOf(segment)===at);
   base=s.slice(0,at)+s.slice(at+segment.length);
   assert.equal(status(base),0);
   if(mode===previous)return s;
 }else if(mode==='remove')return s;
 const out=mode==='remove'?base:base+(base&&!base.endsWith('\n')?nl:'')+managed(mode);
 assert.equal(status(out),mode==='remove'?0:3);
 return out;
}
// Parse JSON(C) and keep source offsets of values and their separators.
function tree(s){
 let p=0;
 const jsonc=client==='vscode'||client==='cursor';
 const ws=()=>{
   for(;;){
     while(p<s.length&&/[ \t\r\n]/.test(s[p]))p++;
     if(jsonc&&s.startsWith('//',p)){p=s.indexOf('\n',p);if(p<0)p=s.length;}
     else if(jsonc&&s.startsWith('/*',p)){p=s.indexOf('*/',p+2);assert(p>=0);p+=2;}
     else return;
   }
 };
 function str(){
   const start=p;assert(s[p++]==='"');
   while(p<s.length){
     if(s[p++]==='"')return JSON.parse(s.slice(start,p));
     if(s[p-1]==='\\')p++;
   }
   throw Error();
 }
 function read(depth){
   assert(depth<100);ws();
   const start=p,c=s[p];
   let fields;
   if(c==='{'||c==='['){
     const end=c==='{'?'}':']';
     if(c==='{')fields=new Map();
     p++;ws();
     while(s[p]!==end){
       const key=p;let name;
       if(fields){name=str();assert(!fields.has(name));ws();assert(s[p++]===':');}
       const item=read(depth+1);
       if(fields)fields.set(name,{key,item});
       ws();
       if(s[p]===end)break;
       assert(s[p++]===',');ws();
       if(s[p]===end)assert(jsonc);
     }
     p++;
   }else if(c==='"')str();
   else{
     while(p<s.length&&!/[\s,\]}\/]/.test(s[p]))p++;
     assert(p>start);JSON.parse(s.slice(start,p));
   }
   return {start,end:p,fields};
 }
 const doc=read(0);ws();assert(p===s.length&&doc.fields);return doc;
}
function json(s){
 const group=client==='vscode'?'servers':'mcpServers';
 const doc=tree(s), section=doc.fields.get(group)?.item;
 if(section)assert(section.fields);
 const hit=section?.fields.get('wiparse');
 const payload=JSON.stringify(entry(mode));
 let out;
 if(hit){
   assert(previous!=='skip');
   const {key,item}=hit;
   assert.deepEqual(JSON.parse(s.slice(item.start,item.end)),entry(previous));
   if(mode!=='remove')out=s.slice(0,item.start)+payload+s.slice(item.end);
   else{
     const before=[...section.fields.values()].filter(x=>x.key<key).at(-1);
     function comma(part){
       for(const match of part.matchAll(/\/\/[^\n]*|\/\*[\s\S]*?\*\/|,/g))if(match[0]===',')return match.index;
       return -1;
     }
     const right=comma(s.slice(item.end,section.end-1));
     let prefix=s.slice(0,key),suffix=s.slice(item.end);
     if(right>=0)suffix=suffix.slice(0,right)+suffix.slice(right+1);
     else if(before){
       const pivot=before.item.end;
       const left=comma(s.slice(pivot,key));assert(left>=0);
       prefix=prefix.slice(0,pivot+left)+prefix.slice(pivot+left+1);
     }
     out=prefix+suffix;
   }
 }else{
   if(mode==='remove')return s;
   const target=section??doc, at=target.start+1;
   const prop='"wiparse":'+payload;
   out=s.slice(0,at)+(section?prop:JSON.stringify(group)+':{'+prop+'}')+
       (target.fields.size?',':'')+s.slice(at);
 }
 const check=tree(out).fields.get(group)?.item.fields?.get('wiparse');
 if(mode==='remove')assert(!check);
 else assert.deepEqual(JSON.parse(out.slice(check.item.start,check.item.end)),entry(mode));
 return out;
}
function apply(){
 assert(Object.hasOwn(conf,client)&&/^[A-Za-z]:\\/.test(file));
 assert(['readonly','full','remove'].includes(mode));
 const key=hash(file.toLowerCase());
 if(previous!=='skip'&&expectedPath!=='legacy')assert.equal(key,expectedPath);
 for(let d=file;d!==path.dirname(d);d=path.dirname(d)){
   const st=fs.lstatSync(d,{throwIfNoEntry:false});
   if(st)assert(!st.isSymbolicLink());
 }
 const stat=fs.statSync(file,{throwIfNoEntry:false});
 if(stat)assert(stat.isFile()&&stat.size<=8*1024*1024&&stat.nlink===1);
 if(!stat&&mode==='remove')return key;
 const original=stat?fs.readFileSync(file):null;
 const bom=original?.subarray(0,3).equals(Buffer.from([239,187,191]));
 const src=original?new TextDecoder('utf-8',{fatal:true}).decode(original):'';
 const text=client==='codex'?toml(src):json(src.trim()?src:'{}');
 const out=Buffer.from((bom?'\ufeff':'')+text);
 if(original?.equals(out))return key;
 fs.mkdirSync(path.dirname(file),{recursive:true});
 const tmp=file+'.'+randomUUID()+'.tmp';
 try{
   fs.writeFileSync(tmp,out,{flag:'wx',mode:0o600});
   if(original){
     fs.writeFileSync(file+'.wiparse-'+randomUUID()+'.bak',original,{flag:'wx',mode:0o600});
     assert(fs.readFileSync(file).equals(original));
     fs.renameSync(tmp,file);
   }else fs.copyFileSync(tmp,file,fs.constants.COPYFILE_EXCL);
 }finally{fs.rmSync(tmp,{force:true})}
 return key;
}
try { console.log(apply()); }
catch { console.error('Agent configuration unavailable, invalid or conflicting.'); process.exitCode=1; }
