import type { ExtensionAPI } from '@earendil-works/pi-coding-agent';
import { Type } from 'typebox';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

// Engineering Core Pi adapter. The Rust `eng` CLI is authoritative for configuration,
// trust, locking and execution; this file only integrates it with Pi.
const cli = process.env.ENG_BIN || 'eng';
const home = process.env.HOME || '';
const policy = (env: string, file: string) => process.env[env] || (existsSync(join(home, '.config/engineering-core', file)) ? join(home, '.config/engineering-core', file) : undefined);
const TASK = '^[a-z][a-z0-9_-]{0,31}$';
const RUN = '^([0-9a-f]{8,32}|latest)$';
const LIMIT = 20000;
const out = (r: { stdout: string; stderr: string }) => (r.stdout + (r.stderr ? '\n' + r.stderr : '')).trim().slice(-LIMIT);
// `--format json` output: the versioned envelope {schema_version, ok, data, diagnostics}
// (eng >= 1.4.0 final), or the bare value from earlier builds. Returns the payload.
function engJson<T>(stdout: string): T | undefined {
  const line = stdout.trim().split('\n')[0];
  let v: unknown;
  try { v = JSON.parse(line); } catch { return undefined; }
  if (v && typeof v === 'object' && 'schema_version' in v && 'data' in v) {
    const env = v as { ok?: boolean; data: T };
    return env.ok === false ? undefined : env.data;
  }
  return v as T;
}
// Human wording for a terminal run. Exit code 69 (EX_UNAVAILABLE) means a prerequisite such as
// the test device is unavailable: reported as blocked, not as a code failure.
function runVerdict(s: { status?: string; exit_code?: number }): string {
  if (s.status === 'passed') return 'PASSED';
  if (s.status === 'failed' && s.exit_code === 69) return 'BLOCKED (exit 69: a prerequisite is unavailable, e.g. the test device is offline; not a code failure)';
  if (s.status === 'failed') return `FAILED (exit ${s.exit_code})`;
  return (s.status ?? 'unknown').toUpperCase();
}
const text = (t: string, details: Record<string, unknown> = {}) => ({ content: [{ type: 'text' as const, text: t }], details });
type Ctx = { cwd: string; hasUI: boolean; ui: { confirm(title: string, message: string): Promise<boolean>; notify?(message: string, type?: 'info' | 'warning' | 'error'): void } };
type EngContext = {
  module: string; environment?: string | null; tasks: string[]; trusted: boolean; runtime: string; timeout_seconds: number;
  environment_status?: { state: string; container?: unknown } | null;
};

const WORKFLOW = `Workflow (classify the request first; classification never authorizes mutation by itself):
- implement / debug / refactor / test: understand the relevant code, state a short plan (request review first for concurrency, lifecycle, protocol or security changes), edit only within the request, then verify with the configured tasks. Read the log on failure; at most 3 repair attempts, then stop and report.
- Builds: use task_start. It returns immediately; the extension watches the run and posts its result into the conversation when it finishes. If the shared environment is busy, the run waits in a first-in-first-out queue (the footer shows its position) and starts by itself; its approval is re-checked when it starts. After task_start, tell the engineer the run ID and END YOUR TURN; do not call task_wait or poll task_status unless the engineer explicitly asks you to wait. engineering_task blocks Pi until the task ends: use it only for tasks known to take well under a minute.
- review / design / explain / docs: read-only by default; no builds unless asked.
- Never run configured build/test commands through bash. Never run \`eng trust\`, \`eng env attach\`, Docker lifecycle commands or SDK initialization yourself; ask the engineer.
- A result counts only for the current code: any edit after a build invalidates it. workflow_status tells you which configured tasks cover the current code. A build script passing does not prove tests ran unless a test task ran. When a test task is configured, the code is verified only after build AND test are verified.
- Run the tasks in dependency order: workflow_status shows a task as \`unmet\` when it needs another task verified on the same code first (usually test needs build); run the required task first, then the dependent one, each via task_start (wait for the first result before starting the second). A test that ran before the build on the same code does not count.
- \`blocked\` (a task exited with code 69) means a prerequisite is unavailable, for example the test device is offline. It is NOT a code failure: report it, ask the engineer to restore the prerequisite, and do not change code or retry in a loop.
- Coverage: if a \`coverage\` task is configured, run it ONLY when the engineer asks for coverage, never automatically after edits. Run the tasks in order (build, test, then coverage; coverage requires the test verified on the same code first), each via task_start. Coverage is reported next to the verdict and never changes it: add a separate "Coverage" line to your report (report generated / failed / blocked / unmet / stale / not run, with the run ID) and quote the coverage summary and report location from the result log.
- Final report after changing code: what changed, then a "Verification" line per configured task taken from workflow_status: verified (run ID) / failed (run ID) / running (run ID) / blocked (say what is unavailable) / unmet (say what must run first) / not run / stale. Never call an uncertain or abandoned run a success, and never retry it automatically.`;

export default function (pi: ExtensionAPI) {
  // ---------------------------------------------------------------- context cache
  // Context (including live readiness) is resolved fresh for each turn; it is cheap.
  async function engContext(cwd: string, signal?: AbortSignal): Promise<{ ctx?: EngContext; error?: string }> {
    const r = await pi.exec(cli, ['--project', cwd, 'context'], { signal }).catch((e: unknown) => ({ code: 127, stdout: '', stderr: String(e) }));
    if (r.code !== 0) return { error: (r.stderr || r.stdout).trim() };
    try { return { ctx: JSON.parse(r.stdout) as EngContext }; } catch { return { error: 'eng context returned invalid JSON' }; }
  }
  const current = (cwd: string, signal?: AbortSignal) => engContext(cwd, signal);

  // ---------------------------------------------------------------- background run watcher
  // task_start returns at once; this watcher polls the CLI (read-only) and posts the
  // result into the conversation, so Pi is never blocked waiting for a build.
  type UiCtx = { hasUI: boolean; ui: { setStatus(key: string, text: string | undefined): void; notify(message: string, type?: 'info' | 'warning' | 'error'): void } };
  type Watched = { id: string; task: string; cwd: string; since: number; queued?: number };
  const watched = new Map<string, Watched>();
  let timer: ReturnType<typeof setInterval> | undefined;
  let polling = false;
  let uiCtx: UiCtx | undefined;
  const ACTIVE = ['queued', 'running', 'cancelling'];
  const age = (ms: number) => { const s = Math.floor(ms / 1000); return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m${String(s % 60).padStart(2, '0')}s`; };
  function render() {
    if (!uiCtx?.hasUI) return;
    const items = [...watched.values()].map(w => `${w.queued ? `⏸ queued #${w.queued}` : '⏳'} ${w.task} ${w.id.slice(0, 8)} ${age(Date.now() - w.since)}`);
    uiCtx.ui.setStatus('engineering-core', items.length ? items.join('  ') : undefined);
  }
  async function poll() {
    if (polling) return;
    polling = true;
    try {
      for (const w of [...watched.values()]) {
        const r = await pi.exec(cli, ['--project', w.cwd, 'status', w.id, '--tail', '40', '--format', 'json']).catch(() => undefined);
        if (!r || r.code !== 0) continue;
        const s = engJson<{ status?: string; exit_code?: number; created?: number; log_tail?: string[]; queue?: { position?: number } | null }>(r.stdout);
        if (!s) continue;
        w.queued = s.status === 'queued' ? (s.queue?.position ?? 1) : undefined;
        // Enveloped output carries the log tail as data; older output prints it after the JSON line.
        const log = s.log_tail ?? r.stdout.split('\n').slice(1);
        if (ACTIVE.includes(s.status ?? '')) continue;
        watched.delete(w.id);
        const ok = s.status === 'passed';
        const verdict = runVerdict(s);
        if (uiCtx?.hasUI) uiCtx.ui.notify(`${w.task} ${w.id.slice(0, 8)}: ${verdict}`, ok ? 'info' : 'error');
        const tail = log.join('\n').trim();
        pi.sendMessage({
          customType: 'engineering-core-run',
          display: true,
          content: `Background task "${w.task}" (run ${w.id}) finished: ${verdict}.` +
            (tail ? `\nLast log lines:\n${tail.slice(-6000)}` : '') +
            `\nReport this result to the engineer. Do not start repairs or re-run anything unless the engineer's current request already asks for it.`,
          details: { run_id: w.id, task: w.task, status: s.status, exit_code: s.exit_code },
        }, { deliverAs: 'followUp', triggerTurn: true });
      }
    } finally {
      polling = false;
      render();
      if (!watched.size && timer) { clearInterval(timer); timer = undefined; }
    }
  }
  function watch(id: string, task: string, cwd: string, ctx: UiCtx, since = Date.now()) {
    if (!/^[0-9a-f]{32}$/.test(id)) return;
    uiCtx = ctx;
    watched.set(id, { id, task, cwd, since });
    render();
    if (!timer) { timer = setInterval(() => { void poll(); }, 5000); timer.unref?.(); }
  }
  // Pick up runs that were started before this session (or before /reload).
  pi.on('session_start', async (_event, ctx) => {
    const r = await pi.exec(cli, ['--project', ctx.cwd, 'list', '--running', '--format', 'json']).catch(() => undefined);
    if (!r || r.code !== 0) return;
    try {
      for (const s of engJson<Array<{ id: string; task: string; created?: number }>>(r.stdout) ?? []) watch(s.id, s.task, ctx.cwd, ctx, (s.created ?? Date.now() / 1000) * 1000);
    } catch { /* not a configured project: nothing to watch */ }
  });
  pi.on('session_shutdown', async () => {
    if (timer) clearInterval(timer);
    timer = undefined;
    uiCtx?.ui.setStatus('engineering-core', undefined);
    watched.clear();
  });

  function section(res: { ctx?: EngContext; error?: string }): string | undefined {
    if (res.error) {
      if (/No project configuration/.test(res.error)) return 'This directory has no Engineering Core configuration. If the engineer wants managed builds/tests, offer engineering_init (shows the proposed .pi/engineering.json and asks for approval).';
      if (/not found|ENOENT|spawn/.test(res.error)) return undefined; // eng not installed: stay silent
      return `Engineering Core configuration is INVALID, so engineering execution is disabled:\n${res.error.slice(0, 1500)}\nAsk the engineer to fix it (\`eng validate\`, \`eng config explain\`). Do not fall back to raw build commands.`;
    }
    const c = res.ctx!;
    const env = c.environment
      ? `${c.environment} (${c.environment_status?.state ?? 'unknown'})${['stopped', 'stale', 'unavailable'].includes(c.environment_status?.state ?? '') ? ` — runner not usable; ask the engineer to run \`eng env attach ${c.environment}\` and run the printed command in the container terminal where envsetup/lunch is done. Do not restart Docker.` : ''}`
      : `none (runtime: ${c.runtime})`;
    return [
      `Engineering Core project: ${c.module}`,
      `Environment: ${env}`,
      `Configured tasks: ${c.tasks.join(', ') || 'none'}${c.tasks.includes('test') ? '' : ' (no test task: report tests as not run)'}; timeout ${c.timeout_seconds}s`,
      `Trusted: ${c.trusted ? 'yes' : 'NO — task tools will fail; ask the engineer to review `eng preview build` and run `eng trust`'}`,
      'Run selectors accept a full ID, an 8+ character prefix, or "latest".',
      WORKFLOW,
    ].join('\n');
  }

  // ---------------------------------------------------------------- verification evidence
  type TaskEvidence = { state: string; run_id?: string; status?: string; exit_code?: number | null; unmet?: string[]; report_only?: boolean };
  type Evidence = { fingerprint: string | null; verdict: string; tasks: Record<string, TaskEvidence>; note: string };
  async function evidence(cwd: string, signal?: AbortSignal): Promise<Evidence | undefined> {
    const r = await pi.exec(cli, ['--project', cwd, 'evidence', '--format', 'json'], { signal }).catch(() => undefined);
    if (!r || r.code !== 0) return undefined;
    return engJson<Evidence>(r.stdout);
  }
  const describe = (e: Evidence) => Object.entries(e.tasks)
    .map(([t, v]) => `${t}: ${v.state.replace('_', ' ')}${v.run_id ? ` (run ${v.run_id.slice(0, 8)})` : ''}${v.unmet?.length ? ` (needs ${v.unmet.join(', ')} verified first)` : ''}${v.report_only ? ' [report only]' : ''}`).join('; ');

  // Fingerprint of the code when the engineer's request arrived. If the code changed during
  // the request and no configured build covers the result, remind once before Pi settles.
  let baseline: string | null | undefined;
  let reminded = new Set<string>();
  pi.on('agent_before_settle', async (event, ctx) => {
    if (baseline === undefined || event.outcome !== 'completed' || reminded.size >= 2) return;
    if ([...watched.values()].some(w => w.cwd === ctx.cwd)) return; // a build is already pending
    const e = await evidence(ctx.cwd);
    if (!e?.fingerprint || e.fingerprint === baseline || reminded.has(e.fingerprint)) return;
    if (e.verdict !== 'not_verified') return; // verified, failed (already known), running or blocked
    reminded.add(e.fingerprint);
    return {
      entries: [...event.entries, {
        type: 'custom_message', customType: 'engineering-core-verification', display: true,
        content: `Engineering Core: the code changed during this request, but the configured build/test results do not cover the current code (${describe(e)}). ` +
          'Either start the missing verification now with task_start (the build first, then the test if one is configured; report the run ID and end your turn), or state explicitly in your report that the changes are NOT verified. Do not make further edits because of this reminder.',
      }],
      continue: true,
    };
  });

  pi.registerTool({name:'workflow_status',label:'Verification status',description:'Which configured build/test results cover the CURRENT code (any edit after a run makes it stale). Use before reporting verification.',parameters:Type.Object({}),async execute(_id,_params,signal,_update,ctx){
    const e=await evidence(ctx.cwd,signal);
    if(!e) return text('Verification status unavailable (no Engineering Core configuration here?)',{exitCode:2});
    return text(`Current code: ${e.verdict.toUpperCase().replace('_',' ')}\n${describe(e)}\n(${e.note})`,{evidence:e});
  }});

  pi.on('before_agent_start', async (event, ctx) => {
    // SAFETY: systemPromptOptions is documented for before_agent_start in Pi 1.8; older SDKs omit it and we return early.
    const opts = (event as unknown as { systemPromptOptions?: { sections?: Record<string, string> } }).systemPromptOptions;
    const res = await current(ctx.cwd);
    const e = res.ctx ? await evidence(ctx.cwd) : undefined;
    if (event.messageType === 'user') {
      baseline = e ? e.fingerprint : undefined;
      reminded = new Set();
    }
    if (!opts) return;
    let s = section(res);
    if (s && e) s += `\nVerification of the current code: ${e.verdict.replace('_', ' ')} (${describe(e)}).`;
    if (!opts.sections) opts.sections = {};
    if (s) opts.sections['engineering_core'] = s; else delete opts.sections['engineering_core'];
  });

  // ---------------------------------------------------------------- approval
  // Show the exact expanded commands and bind the approval to the digest from the same plan.
  // The worker refuses to run if the configuration or environment profile changed afterwards.
  // Opt-in per project: `"auto_approve": ["build", "test"]` in .pi/engineering.json skips the prompt for
  // those tasks. Only build, test, lint and coverage can be listed. The key is part of the configuration digest, so
  // `plan` fails (not trusted) when it was edited after `eng trust`; the engineer enabled it by trusting.
  function autoApproved(planJson: string, task: string): boolean {
    if (!['build', 'test', 'lint', 'coverage'].includes(task)) return false;
    try {
      const cwd = JSON.parse(planJson).cwd;
      if (typeof cwd !== 'string') return false;
      const list = JSON.parse(readFileSync(join(cwd, '.pi', 'engineering.json'), 'utf8')).auto_approve;
      return Array.isArray(list) && list.includes(task);
    } catch { return false; }
  }
  async function approve(title: string, task: string, signal: AbortSignal | undefined, ctx: Ctx) {
    const plan = await pi.exec(cli, ['--project', ctx.cwd, 'plan', task], { signal });
    let digest: string | undefined; try { const d = JSON.parse(plan.stdout).digest; if (typeof d === 'string' && /^[0-9a-f]{64}$/.test(d)) digest = d; } catch { digest = undefined; /* invalid plan JSON: reported below */ }
    if (plan.code !== 0 || !digest) return { error: text(out(plan) || 'Invalid plan', { exitCode: plan.code }) };
    if (autoApproved(plan.stdout, task)) { if (ctx.hasUI) ctx.ui.notify?.(`${task}: auto-approved by auto_approve in .pi/engineering.json`, 'info'); return { digest }; }
    if (!ctx.hasUI || !await ctx.ui.confirm(title, plan.stdout.trim())) return { error: text('Not approved') };
    return { digest };
  }

  // ---------------------------------------------------------------- model routing
  pi.registerTool({name:'model_route',label:'Model recommendation',description:'Recommend a configured model; does not switch models or send project data.',parameters:Type.Object({role:Type.Union(['analyze','implement','debug','review','test','docs'].map(x=>Type.Literal(x))),risk:Type.Union([Type.Literal('low'),Type.Literal('medium'),Type.Literal('high')])}),async execute(_id,params,signal){
    const p=policy('ENG_MODEL_POLICY','models.json');
    if(!p) return text('No model policy: run `eng setup` or set ENG_MODEL_POLICY');
    const r=await pi.exec(cli,['route',p,params.role,params.risk],{signal});
    return text(out(r),{exitCode:r.code});
  }});
  // Feature-detect the SDK; never silently change a model.
  pi.registerTool({name:'model_route_advanced',label:'Advanced model routing',description:'Recommend or request human-approved model switch using reviewed policy and live SDK inventory when available.',parameters:Type.Object({role:Type.Union(['analyze','implement','debug','review','test','docs'].map(x=>Type.Literal(x))),risk:Type.Union(['low','medium','high'].map(x=>Type.Literal(x))),tags:Type.Optional(Type.Array(Type.String())),estimated_context_tokens:Type.Optional(Type.Integer({minimum:0})),requires_tools:Type.Optional(Type.Boolean()),failures:Type.Optional(Type.Integer({minimum:0})),previous_tier:Type.Optional(Type.String()),apply:Type.Optional(Type.Boolean())}),async execute(_id,params,signal,_update,ctx){
    const p=policy('ENG_ROUTING_POLICY','routing.json');
    if(!p) return text('No routing policy: run `eng setup` or set ENG_ROUTING_POLICY');
    // SAFETY: both members are optional and feature-detected before use.
    const sdk=ctx as unknown as {modelRegistry?:{getAvailable?:()=>Array<{provider:string;id:string}>}};
    // SAFETY: setModel is optional; absence falls back to manual selection.
    const api=pi as unknown as {setModel?:(model:unknown)=>Promise<boolean>};
    const available=sdk.modelRegistry?.getAvailable?.();
    const {apply,...task}=params;
    const descriptor={...task,inventory:available?.map(m=>({provider:m.provider,model:m.id}))};
    const r=await pi.exec(cli,['route-advanced',p,JSON.stringify(descriptor)],{signal});
    if(r.code!==0||!apply) return text(out(r),{exitCode:r.code});
    const rec=JSON.parse(r.stdout);
    const selected=available?.find(m=>m.provider===rec.provider&&m.id===rec.model);
    if(!selected||!api.setModel||!ctx.hasUI) return text(out(r)+'\nSwitch unavailable; select manually.');
    if(!await ctx.ui.confirm('Switch AI model',`${rec.provider}/${rec.model} (thinking recommendation: ${rec.thinking})`)) return text('Model switch not approved');
    const ok=await api.setModel(selected);
    return text(out(r)+(ok?'\nModel switch accepted by SDK; set thinking manually.':'\nModel switch rejected by SDK.'));
  }});

  // ---------------------------------------------------------------- project and environment
  pi.registerTool({name:'environment_status',label:'Environment status',description:'Check the project\'s registered or configured environment and runner readiness; does not start or stop anything.',parameters:Type.Object({}),async execute(_id,_params,signal,_update,ctx){
    const r=await pi.exec(cli,['--project',ctx.cwd,'env','status','--format','json'],{signal});
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'project_context',label:'Project context',description:'Resolve engineering roots, environment, configured tasks and trust state',parameters:Type.Object({}),async execute(_id,_params,signal,_update,ctx){
    const res=await current(ctx.cwd,signal);
    return res.ctx ? text(JSON.stringify(res.ctx,null,2),{context:res.ctx}) : text(res.error||'unavailable',{exitCode:2});
  }});
  pi.registerTool({name:'engineering_init',label:'Initialize engineering configuration',description:'Propose a minimal .pi/engineering.json for this module (discovers build system and registered shared environment) and write it after human approval. Never trusts it.',parameters:Type.Object({build_script:Type.Optional(Type.String({description:'Module-relative build script, when the build system cannot be inferred (e.g. AOSP modules)'})),test_script:Type.Optional(Type.String()),environment:Type.Optional(Type.String({pattern:TASK})),timeout_seconds:Type.Optional(Type.Integer({minimum:1}))}),async execute(_id,params,signal,_update,ctx){
    const a=['--project',ctx.cwd,'init'];
    if(params.build_script) a.push('--build-script',params.build_script);
    if(params.test_script) a.push('--test-script',params.test_script);
    if(params.environment) a.push('--environment',params.environment);
    if(params.timeout_seconds) a.push('--timeout',String(params.timeout_seconds));
    const dry=await pi.exec(cli,[...a,'--dry-run'],{signal});
    if(dry.code!==0) return text(out(dry),{exitCode:dry.code});
    if(!ctx.hasUI||!await ctx.ui.confirm('Write engineering configuration',dry.stdout.trim())) return text('Not approved');
    const r=await pi.exec(cli,[...a,'--yes'],{signal});
    return text(out(r)+'\nThe engineer must review `eng preview build` and run `eng trust` before tasks can run.',{exitCode:r.code});
  }});

  // ---------------------------------------------------------------- tasks
  pi.registerTool({name:'engineering_task',label:'Engineering task',description:'Run a configured build, test or lint task in the FOREGROUND with human approval; Pi is blocked until it ends. Use only for tasks that take well under a minute; prefer task_start. On failure the result includes the end of the log and a run ID for task_log.',parameters:Type.Object({task:Type.Union([Type.Literal('build'),Type.Literal('test'),Type.Literal('lint')])}),async execute(_id,params,signal,_update,ctx){
    const a=await approve('Engineering task',params.task,signal,ctx); if(a.error) return a.error;
    const r=await pi.exec(cli,['--project',ctx.cwd,'run',params.task,'--expected-digest',a.digest,'--tail','60'],{signal});
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'task_start',label:'Start task',description:'Start an approved configured task in the background and return immediately. The extension watches it and posts the result into the conversation when it finishes, so tell the engineer the run ID and end your turn; do not call task_wait unless asked to wait. If the project or shared environment is busy, the task waits in a first-in-first-out queue and starts automatically (its approval is re-checked then); a start that cannot be accepted is reported immediately.',parameters:Type.Object({task:Type.String({pattern:TASK})}),async execute(_id,params,signal,_update,ctx){
    const a=await approve('Start task',params.task,signal,ctx); if(a.error) return a.error;
    const r=await pi.exec(cli,['--project',ctx.cwd,'start',params.task,'--expected-digest',a.digest],{signal});
    let id='';
    try { id=JSON.parse(r.stdout.split('\n')[0]).id ?? ''; } catch { id=''; /* start failed: reported below */ }
    if(r.code===0 && id){ watch(id,params.task,ctx.cwd,ctx); return text(`Started ${params.task} as run ${id}. It runs in the background (or waits in the queue if the environment is busy); its result will be posted here when it finishes (footer shows progress).`,{exitCode:0,run_id:id}); }
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'task_list',label:'Task history',description:'Recent runs of this project (newest first)',parameters:Type.Object({limit:Type.Optional(Type.Integer({minimum:1,maximum:50})),status:Type.Optional(Type.Union(['running','failed','passed'].map(x=>Type.Literal(x))))}),async execute(_id,params,signal,_update,ctx){
    const a=['--project',ctx.cwd,'list','--limit',String(params.limit??10)]; if(params.status) a.push('--'+params.status);
    const r=await pi.exec(cli,a,{signal});
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'task_status',label:'Task status',description:'State of a task (run ID, unique prefix or "latest"), with the last 20 log lines',parameters:Type.Object({run_id:Type.String({pattern:RUN})}),async execute(_id,params,signal,_update,ctx){
    const r=await pi.exec(cli,['--project',ctx.cwd,'status',params.run_id,'--tail','20'],{signal});
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'task_wait',label:'Task wait',description:'Block Pi until a task finishes (default 60 s, max 600 s). Only use when the engineer explicitly asks to wait; background runs are reported automatically. Exit code 3 means still running. A failed run includes the end of its log.',parameters:Type.Object({run_id:Type.String({pattern:RUN}),timeout_seconds:Type.Optional(Type.Integer({minimum:1,maximum:600}))}),async execute(_id,params,signal,_update,ctx){
    const r=await pi.exec(cli,['--project',ctx.cwd,'wait',params.run_id,'--tail','60','--timeout',String(params.timeout_seconds??60)],{signal});
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'task_cancel',label:'Task cancel',description:'Request cancellation of a task with human approval. Unconfirmed termination retains a blocking state.',parameters:Type.Object({run_id:Type.String({pattern:RUN})}),async execute(_id,params,signal,_update,ctx){
    // Resolve the selector once and bind approval to the full ID.
    const s=await pi.exec(cli,['--project',ctx.cwd,'status',params.run_id],{signal});
    let id='', label=params.run_id; try { const j=JSON.parse(s.stdout.split('\n')[0]); id=j.id; label=`${j.task} (${j.status})\n${j.id}`; } catch { id=''; /* unresolved selector: reported below */ }
    if(!/^[0-9a-f]{32}$/.test(id)) return text(out(s)||'Unknown run',{exitCode:s.code});
    if(!ctx.hasUI || !await ctx.ui.confirm('Cancel task',label)) return text('Not approved');
    const r=await pi.exec(cli,['--project',ctx.cwd,'cancel',id],{signal});
    return text(out(r),{exitCode:r.code});
  }});
  pi.registerTool({name:'task_log',label:'Task log',description:'Show state and the last log lines of a task (run ID, unique prefix or "latest")',parameters:Type.Object({run_id:Type.String({pattern:RUN}),lines:Type.Optional(Type.Integer({minimum:1,maximum:500}))}),async execute(_id,params,signal,_update,ctx){
    const r=await pi.exec(cli,['--project',ctx.cwd,'log',params.run_id].concat(params.lines?['--tail',String(params.lines)]:[]),{signal});
    return text(out(r),{exitCode:r.code});
  }});
}
