import path from 'node:path';
import {normalizeResult} from '../../sdk.mjs';
import {attachArtifacts,writeReportWithEvidence} from '../../sdk.mjs';

export function wattsToMilliwatts(n) {
  if(typeof n!=='number'||!Number.isFinite(n*1000))throw Error("finite watts required");
  return n*1000;
}
export async function preflight(){
  return normalizeResult({ok:wattsToMilliwatts(1.5)===1500,step:'synthetic_units'},'preflight');
}
export async function stop(){return normalizeResult({ok:true,step:'no_hardware'},'stop')}
export default async function run(ctx){
  if(ctx.lifecycle==='preflight')return preflight();
  if(ctx.lifecycle==='stop')return stop();
  const layout=ctx.layout;
  if(!layout?.artifacts_dir)throw Error("runner layout required");
  const out=path.join(layout.artifacts_dir,'reports','summary.md');
  const rows=[0,1.5,2.75].map(v=>'| '+v+' | '+wattsToMilliwatts(v)+' |');
  writeReportWithEvidence(ctx.plugin,layout,out,[
    '# Synthetic data / 模拟数据','','无硬件连接，仅验证单位换算。无产品判定。','',
    '| Input (W) | Output (mW) |','|---:|---:|',...rows,''
  ].join('\n'));
  return normalizeResult(attachArtifacts({ok:true,summary_md:out,plugin:ctx.plugin.id,
    type:ctx.plugin.type,simulation:true},ctx.plugin,layout),'run');
}
