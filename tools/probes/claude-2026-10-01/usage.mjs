import {query} from './package/sdk.mjs';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
const env=Object.fromEntries(Object.entries(process.env).filter(([k])=>!/^(ANTHROPIC_|CLAUDE_|CLAUDECODE$)/.test(k)));
env.CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC='1';
let release,finish,child;
async function* input(){await new Promise(r=>release=r);yield{type:'user',session_id:'',parent_tool_use_id:null,message:{role:'user',content:'/usage'}};await new Promise(r=>finish=r);}
const q=query({prompt:input(),options:{pathToClaudeCodeExecutable:process.env.SITTA_CLAUDE_BIN,cwd:process.cwd(),env,tools:[],settingSources:[],strictMcpConfig:true,persistSession:false,permissionMode:'dontAsk',extraArgs:{'safe-mode':null,restricted:null,'no-chrome':null},spawnClaudeCodeProcess(o){child=spawn(o.command,o.args,{cwd:o.cwd,env:o.env,signal:o.signal,stdio:['pipe','pipe','pipe']});return child;}}});
const timer=setTimeout(()=>q.close(),30000);
try{
 await q.initializationResult();
 console.log(JSON.stringify({before:await q.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET({skipBehaviors:true})}));
 release();
 for await(const m of q){
  console.log(JSON.stringify({type:m.type,subtype:m.subtype,usage_report:m.usage_report,usageReport:m.usageReport,usage:m.usage,modelUsage:m.modelUsage,result:m.result,content:m.message?.content}));
  if(m.type==='result')break;
 }
}finally{clearTimeout(timer);finish?.();const exited=child&&once(child,'close');q.close();if(exited)console.log(JSON.stringify({closed:await exited}));}
