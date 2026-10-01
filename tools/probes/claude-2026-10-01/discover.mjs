import { query } from './package/sdk.mjs';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(ANTHROPIC_|CLAUDE_|CLAUDECODE$)/.test(k)));
env.CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC = '1';
let child, release;
async function* input() { await new Promise(r => release = r); }
const q = query({prompt: input(), options: {
  pathToClaudeCodeExecutable: process.env.SITTA_CLAUDE_BIN,
  cwd: process.cwd(), env, tools: [], settingSources: [], strictMcpConfig: true,
  persistSession: false, permissionMode: 'dontAsk',
  extraArgs: {'safe-mode': null, restricted: null, 'no-chrome': null},
  spawnClaudeCodeProcess(o) { child = spawn(o.command, o.args, {cwd:o.cwd,env:o.env,signal:o.signal,stdio:['pipe','pipe','pipe']}); return child; },
}});
const deadline = setTimeout(() => q.close(), 30000);
try {
  const start = Date.now();
  const init = await q.initializationResult();
  console.log(JSON.stringify({account: {subscriptionType:init.account.subscriptionType,tokenSource:init.account.tokenSource,apiKeySource:init.account.apiKeySource}, models:init.models, initialization_ms:Date.now()-start}));
  const t = Date.now();
  const usage = await q.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET({skipBehaviors:true});
  console.log(JSON.stringify({usage,query_ms:Date.now()-t}));
} finally {
  clearTimeout(deadline); release?.();
  const exited = child && once(child, 'close'); q.close();
  if (exited) console.log(JSON.stringify({closed:await exited}));
}
