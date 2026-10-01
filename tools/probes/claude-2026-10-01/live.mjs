import {query} from './package/sdk.mjs';
import {spawn, spawnSync} from 'node:child_process';
import {once} from 'node:events';
import {mkdtempSync,readFileSync,realpathSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {resolve,join} from 'node:path';
import {randomUUID,createHash} from 'node:crypto';
import assert from 'node:assert/strict';
const env=Object.fromEntries(Object.entries(process.env).filter(([k])=>!/^(ANTHROPIC_|CLAUDE_|CLAUDECODE$)/.test(k)));
env.CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC='1';
const cwd=realpathSync(mkdtempSync(join(tmpdir(),'sitta-claude-')));
const emit=(kind,data)=>console.log(JSON.stringify({kind,data}));
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
function session(tools){
  let child, ended=false, wake; const queue=[], messages=[];
  async function* input(){while(!ended){if(queue.length)yield queue.shift();else await new Promise(r=>wake=r);}}
  const q=query({prompt:input(),options:{
    pathToClaudeCodeExecutable:process.env.SITTA_CLAUDE_BIN,cwd,env,
    model:'sonnet',effort:'low',tools,settingSources:[],strictMcpConfig:true,
    persistSession:false,permissionMode:'manual',includePartialMessages:true,maxTurns:6,
    systemPrompt:'Complete only the requested small fixture operation. Do not delegate. Use only the explicitly available file tools. Never change configuration.',
    extraArgs:{'safe-mode':null,restricted:null,'no-chrome':null},
    canUseTool:async(name,input)=>{
      const allowed=tools.includes(name)&&resolve(cwd,String(input.file_path))===join(cwd,'math.py');
      emit('permission',{name,allowed});
      return allowed?{behavior:'allow',updatedInput:input}:{behavior:'deny',message:'Only math.py in the disposable fixture directory is allowed.'};
    },
    spawnClaudeCodeProcess(o){child=spawn(o.command,o.args,{cwd:o.cwd,env:o.env,signal:o.signal,stdio:['pipe','pipe','pipe']});return child;},
  }});
  let consumerError, cancelArmed=false,cancelPromise, lastRate;
  const consume=(async()=>{try{for await(const m of q){
    messages.push(m);
    if(m.type==='system'&&m.subtype==='init')emit('init',{model:m.model,tools:m.tools,capabilities:m.capabilities,apiKeySource:m.apiKeySource});
    if(m.type==='rate_limit_event'){lastRate={value:m.rate_limit_info,receivedAt:Date.now()};emit('rate',m.rate_limit_info);}
    if(m.type==='result')emit('result',{subtype:m.subtype,is_error:m.is_error,usage:m.usage,modelUsage:m.modelUsage,total_cost_usd:m.total_cost_usd,num_turns:m.num_turns,result:m.result,errors:m.errors});
    if(cancelArmed&&m.type==='stream_event'&&m.event?.type==='message_start'){
      cancelArmed=false; cancelPromise=q.interrupt().then(r=>{emit('interrupt',r);return r;});
    }
  }}catch(e){consumerError=e;}})();
  return {q,messages,get lastRate(){return lastRate;},
    send(text,cancel=false){cancelArmed=cancel;queue.push({type:'user',uuid:randomUUID(),session_id:'',parent_tool_use_id:null,message:{role:'user',content:text}});wake?.();},
    async result(after){const deadline=Date.now()+60000;while(Date.now()<deadline){if(consumerError)throw consumerError;const r=messages.slice(after).find(m=>m.type==='result');if(r){if(cancelPromise)await cancelPromise;return r;}await sleep(20);}throw Error('probe result deadline');},
    async close(){ended=true;wake?.();const exited=child&&once(child,'close');q.close();if(exited)emit('closed',await exited);await consume;},
  };
}
async function preflight(s){
  const start=Date.now();const u=await s.q.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET({skipBehaviors:true});
  emit('quota',{query_ms:Date.now()-start,subscription_type:u.subscription_type,rate_limits_available:u.rate_limits_available,rate_limits:u.rate_limits,session:u.session});
  assert.equal(u.subscription_type,'pro');assert.equal(u.rate_limits_available,true);
  assert.notEqual(u.rate_limits.extra_usage?.is_enabled,true);
  if(u.rate_limits.extra_usage?.is_enabled!==false){
    const e=s.lastRate;
    assert.ok(e&&Date.now()-e.receivedAt<10000,'Missing current extra-usage evidence');
    assert.equal(e.value.overageStatus,'rejected');
    assert.equal(e.value.overageDisabledReason,'org_level_disabled');
    assert.equal(e.value.isUsingOverage,false);
    emit('extra_usage_evidence',{source:'same-session rate_limit_event',receivedAt:e.receivedAt});
  }
  for(const key of ['five_hour','seven_day']){const w=u.rate_limits[key];assert.ok(Number.isFinite(w?.utilization)&&w.utilization<80);assert.ok(Date.parse(w.resets_at)>Date.now());}
}
emit('fixture',{cwd});
let s=session(['Read','Write']);
try{
  const init=await s.q.initializationResult();
  emit('model',{selected:init.models.find(m=>m.value==='sonnet')});
  await preflight(s);
  let before=s.messages.length;s.send('Create math.py containing only a Python function add(a, b) that returns a + b. Use the Write tool.');
  let r=await s.result(before);assert.equal(r.is_error,false);
  assert.ok(readFileSync(join(cwd,'math.py'),'utf8').includes('def add('));
  await preflight(s);before=s.messages.length;
  s.send('Keep add unchanged and add subtract(a, b) returning a - b to math.py. Read the current file and write the updated content. No other files.');
  r=await s.result(before);assert.equal(r.is_error,false);
}finally{await s.close();}
const file=join(cwd,'math.py');
const validation=spawnSync('python3',['-c',`import ast,sys
t=ast.parse(open(sys.argv[1]).read())
assert len(t.body)==2
for f,name,op in zip(t.body,['add','subtract'],[ast.Add,ast.Sub]):
 assert isinstance(f,ast.FunctionDef) and f.name==name
 assert [a.arg for a in f.args.args]==['a','b'] and not f.decorator_list
 assert len(f.body)==1 and isinstance(f.body[0],ast.Return)
 e=f.body[0].value
 assert isinstance(e,ast.BinOp) and isinstance(e.op,op)
 assert isinstance(e.left,ast.Name) and e.left.id=='a'
 assert isinstance(e.right,ast.Name) and e.right.id=='b'
print('AST passed')`,file],{encoding:'utf8'});
emit('validation',{status:validation.status,stdout:validation.stdout,stderr:validation.stderr});assert.equal(validation.status,0);
const hash=()=>createHash('sha256').update(readFileSync(file)).digest('hex');const firstHash=hash();await sleep(1000);assert.equal(hash(),firstHash);emit('file_stable_1s',{sha256:firstHash});
s=session([]);
try{
  await s.q.initializationResult();await preflight(s);const before=s.messages.length;
  s.send('List the integers from 1 to 2000, one per line. Do not use any tools.',true);
  await s.result(before);
}finally{await s.close();}
assert.equal(hash(),firstHash);emit('completed',{file});
