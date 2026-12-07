import type { ExtensionAPI } from '@mariozechner/pi-coding-agent';
import { Type } from '@sinclair/typebox';
const cli = process.env.ENG_BIN || 'eng';
const TASK = '^[a-z][a-z0-9_-]{0,31}$';
const RUN = '^[0-9a-f]{32}$';
const out = (r: { stdout: string; stderr: string }) => (r.stdout + (r.stderr ? '\n' + r.stderr : '')).trim().slice(-20000);
const text = (t: string, details: object = {}) => ({ content: [{ type: 'text' as const, text: t }], details });
type Ctx = { cwd: string; hasUI: boolean; ui: { confirm(title: string, message: string): Promise<boolean> } };
export default function(pi: ExtensionAPI) {
  // Show the exact expanded commands and bind the approval to the configuration digest from the same plan.
  // The worker/controller refuses to run if the configuration changed afterwards.
  async function approve(title: string, task: string, signal: AbortSignal | undefined, ctx: Ctx) {
    const plan = await pi.exec(cli, [ '--project', ctx.cwd, 'plan', task], { signal });
    let digest: string | undefined; try { const d = JSON.parse(plan.stdout).digest; if (typeof d === 'string' && /^[0-9a-f]{64}$/.test(d)) digest = d; } catch {}
    if (plan.code !== 0 || !digest) return { error: text(out(plan) || 'Invalid plan', { exitCode: plan.code }) };
    if (!ctx.hasUI || !await ctx.ui.confirm(title, plan.stdout.trim())) return { error: text('Not approved') };
    return { digest };
  }
  pi.registerTool({name:'model_route',label:'Model recommendation',description:'Recommend a configured model; does not switch models or send project data.',parameters:Type.Object({role:Type.Union(['analyze','implement','debug','review','test','docs'].map(x=>Type.Literal(x))),risk:Type.Union([Type.Literal('low'),Type.Literal('medium'),Type.Literal('high')])}),async execute(_id,params,signal){
    const policy=process.env.ENG_MODEL_POLICY;
    if(!policy) return text('Set ENG_MODEL_POLICY to a reviewed policy file');
    const r=await pi.exec(cli,['route',policy,params.role,params.risk],{signal});
    return text(out(r),{exitCode:r.code});
  }});
  // Feature-detect the SDK; never silently change a model.
  pi.registerTool({name:'model_route_advanced',label:'Advanced model routing',description:'Recommend or request human-approved model switch using reviewed policy and live SDK inventory when available.',parameters:Type.Object({role:Type.Union(['analyze','implement','debug','review','test','docs'].map(x=>Type.Literal(x))),risk:Type.Union(['low','medium','high'].map(x=>Type.Literal(x))),tags:Type.Optional(Type.Array(Type.String())),estimated_context_tokens:Type.Optional(Type.Integer({minimum:0})),requires_tools:Type.Optional(Type.Boolean()),failures:Type.Optional(Type.Integer({minimum:0})),previous_tier:Type.Optional(Type.String()),apply:Type.Optional(Type.Boolean())}),async execute(_id,params,signal,_update,ctx){
    const policy=process.env.ENG_ROUTING_POLICY;
    if(!policy) return text('Set ENG_ROUTING_POLICY to a reviewed policy file');
    const sdk=ctx as unknown as {modelRegistry?:{getAvailable?:()=>Array<{provider:string;id:string}>}};
    const api=pi as unknown as {setModel?:(model:unknown)=>Promise<boolean>};
    const available=sdk.modelRegistry?.getAvailable?.();
    const {apply,...task}=params;
    const descriptor={...task,inventory:available?.map(m=>({provider:m.provider,model:m.id}))};
    const r=await pi.exec(cli,['route-advanced',policy,JSON.stringify(descriptor)],{signal});
    if(r.code!==0||!apply) return text(out(r),{exitCode:r.code});
    const rec=JSON.parse(r.stdout);
    const selected=available?.find(m=>m.provider===rec.provider&&m.id===rec.model);
    if(!selected||!api.setModel||!ctx.hasUI) return text(out(r)+'\nSwitch unavailable; select manually.');
    if(!await ctx.ui.confirm('Switch AI model',`${rec.provider}/${rec.model} (thinking recommendation: ${rec.thinking})`)) return text('Model switch not approved');
    const ok=await api.setModel(selected);
    return text(out(r)+(ok?'\nModel switch accepted by SDK; set thinking manually.':'\nModel switch rejected by SDK.'));
  }});
  pi.registerTool({name:'environment_status',label:'Environment status',description:'Check the configured persistent environment; does not start or stop it.',parameters:Type.Object({}),async execute(_id,_params,signal,_update,ctx){
    const r=await pi.exec(cli,['--project',ctx.cwd,'env','status'],{signal});
    return {content:[{type:'text',text:r.stdout+'\n'+r.stderr}],details:{code:r.code}};
  }});
  pi.registerTool({name:'project_context',label:'Project context',description:'Resolve engineering roots',parameters:Type.Object({}),async execute(_id,_params,_signal,_update,ctx){
    const r=await pi.exec(cli,['--project',ctx.cwd,'context']);
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'engineering_task',label:'Engineering task',description:'Run a configured build, test or lint task in the foreground with human approval. On failure the result includes the end of the log and a run ID for task_log.',parameters:Type.Object({task:Type.Union([Type.Literal('build'),Type.Literal('test'),Type.Literal('lint')])}),async execute(_id,params,signal,_update,ctx){
    const a=await approve('Engineering task',params.task,signal,ctx); if(a.error) return a.error;
    const r=await pi.exec(cli,['--project',ctx.cwd,'run',params.task,'--expected-digest',a.digest,'--tail','60'],{signal});
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'task_start',label:'Start task',description:'Start an approved configured task in the background. Returns its state; if the project is busy or the start fails, the error is reported immediately. Follow with task_wait or task_status.',parameters:Type.Object({task:Type.String({pattern:TASK})}),async execute(_id,params,signal,_update,ctx){
    const a=await approve('Start task',params.task,signal,ctx); if(a.error) return a.error;
    const r=await pi.exec(cli,['--project',ctx.cwd,'start',params.task,'--expected-digest',a.digest],{signal});
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'task_status',label:'Task status',description:'State of a task by run ID, with the last 20 log lines',parameters:Type.Object({run_id:Type.String({pattern:RUN})}),async execute(_id,params,signal){
    const r=await pi.exec(cli,['status',params.run_id,'--tail','20'],{signal});
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'task_wait',label:'Task wait',description:'Wait for a task to finish (default 120 s, max 600 s). Exit code 3 means it is still running: call again. A failed run includes the end of its log.',parameters:Type.Object({run_id:Type.String({pattern:RUN}),timeout_seconds:Type.Optional(Type.Integer({minimum:1,maximum:600}))}),async execute(_id,params,signal){
    const r=await pi.exec(cli,['wait',params.run_id,'--tail','60','--timeout',String(params.timeout_seconds??120)],{signal});
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'task_cancel',label:'Task cancel',description:'Request cancellation of a task by run ID, with human approval. Unconfirmed termination retains a blocking state.',parameters:Type.Object({run_id:Type.String({pattern:RUN})}),async execute(_id,params,signal,_update,ctx){
    const s=await pi.exec(cli,['status',params.run_id],{signal});
    let label=params.run_id; try { const j=JSON.parse(s.stdout.split('\n')[0]); label=`${j.task} (${j.status})\n${params.run_id}`; } catch {}
    if(!ctx.hasUI || !await ctx.ui.confirm('Cancel task',label)) return text('Not approved');
    const r=await pi.exec(cli,['cancel',params.run_id],{signal});
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'task_log',label:'Task log',description:'Show state and the last log lines of a task by run ID',parameters:Type.Object({run_id:Type.String({pattern:RUN}),lines:Type.Optional(Type.Integer({minimum:1,maximum:500}))}),async execute(_id,params,signal){
    const r=await pi.exec(cli,['log',params.run_id].concat(params.lines?['--tail',String(params.lines)]:[]),{signal});
    return text(out(r),{exitCode:r.code});
  }});
}
