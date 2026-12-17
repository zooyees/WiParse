// Node 18+. Only the destination port is configurable.
const port = Number(process.argv[2] || 7878);
if(!Number.isInteger(port)||port<1||port>65535)throw Error("invalid port");
const res=await fetch('http://127.0.0.1:'+port+'/v1/invoke',{
  method:'POST',redirect:'error',signal:AbortSignal.timeout(5000),
  headers:{'Content-Type':'application/json'},body:JSON.stringify({method:'system.version',params:{}})
});
const result=await res.json();
if(!res.ok||result.ok!==true||result.cmd!=='system.version')throw Error(result.error?.message||String(res.status));
console.log(result.data.version);
