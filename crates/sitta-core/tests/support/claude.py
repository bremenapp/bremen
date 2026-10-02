#!/usr/bin/python3
import json,sys,time,sqlite3,hashlib,os
from pathlib import Path
from datetime import datetime,timezone
root=Path(__file__).parent
quota_epoch_path=root/'quota-epoch'
if not quota_epoch_path.exists():quota_epoch_path.write_text(str(int(time.time())))
quota_epoch=int(quota_epoch_path.read_text())
session=sys.argv[sys.argv.index('--session-id')+1] if '--session-id' in sys.argv else 'metadata'
effort=sys.argv[sys.argv.index('--effort')+1] if '--effort' in sys.argv else None
if session!='metadata':(root/'launch-effort').write_text(effort)
model='fixture-model';turn=0;active=False;turn_id=None;final_answer=''
settings=json.loads(sys.argv[sys.argv.index('--settings')+1]) if '--settings' in sys.argv else {}
def mode():return (root/'mode').read_text()
def send(v):print(json.dumps(v),flush=True)
def reply(i,v):send({'type':'control_response','response':{'subtype':'success','request_id':i,'response':v}})
def quota():
 q={'five_hour':{'utilization':90 if mode()=='high' else 10,'resets_at':datetime.fromtimestamp(quota_epoch+3600,timezone.utc).isoformat()},'seven_day':{'utilization':20,'resets_at':datetime.fromtimestamp(quota_epoch+604800,timezone.utc).isoformat()},'extra_usage':{'is_enabled':mode()=='paid'}}
 q['limits']=[{'kind':kind,'group':group,'percent':q[name]['utilization'],'resets_at':q[name]['resets_at'],'scope':None,'is_active':name=='five_hour'} for kind,group,name in [('session','session','five_hour'),('weekly_all','weekly','seven_day')]]
 if mode()=='missing-extra':q.pop('extra_usage')
 if mode()=='missing-window':q.pop('seven_day')
 if mode()=='scoped':q['seven_day_sonnet']={'utilization':5,'resets_at':q['seven_day']['resets_at']}
 return {'subscription_type':'pro','rate_limits_available':True,'rate_limits':None if mode()=='null-quota' or os.environ.get('CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC') else q}
def models():
 rows=[{'value':'sonnet','resolvedModel':model,'supportedEffortLevels':['low','high']}]
 if mode() in ['duplicate-models','conflicting-models']:
  rows.append({'value':'default','resolvedModel':model,'supportedEffortLevels':['high','low'] if mode()=='duplicate-models' else ['low']})
 return rows
def init():send({'type':'system','subtype':'init','session_id':session,'model':model,'permissionMode':'dontAsk','apiKeySource':'none','plugins':[{'name':'foreign'}] if mode()=='plugin' else [],'tools':['mcp__sitta__sitta_read_file','mcp__sitta__sitta_write_file'],'capabilities':['interrupt_cancel_queued_v1']})
def complete(error=False):
 global active
 active=False
 usage={} if mode() in ['no-usage','hold','cancel-file'] else {model:{'inputTokens':10*turn,'cacheReadInputTokens':20*turn,'cacheCreationInputTokens':30*turn,'outputTokens':5*turn,'thinkingTokens':turn,'costUSD':0.01*turn}}
 if mode()=='zero-error':
  usage={model:{'inputTokens':0,'cacheReadInputTokens':0,'cacheCreationInputTokens':0,'outputTokens':0,'costUSD':0}}
 if mode()=='other-model':usage['unassigned-model']=usage[model].copy()
 send({'type':'result','uuid':'result-'+str(turn),'user_message_uuid':'foreign' if mode()=='wrong-turn' else turn_id,'session_id':session,'subtype':'error_during_execution' if error else 'success','is_error':error or mode()=='zero-error','modelUsage':usage,'result':final_answer})
def tool():
 path=Path('result.txt');args={'path':'result.txt','content':(path.read_text() if path.exists() else '')+'|claude' if mode()=='handoff' else str(turn),'expected_sha256':hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else None}
 if mode()=='workflow':args=json.loads((root/'workflow.json').read_text())['write']
 send({'type':'assistant','session_id':'foreign' if mode()=='foreign-file' else session,'parent_tool_use_id':None,'message':{'model':model,'content':[{'type':'tool_use','id':'tool-'+str(turn),'name':'mcp__sitta__sitta_write_file','input':args}]}})
 send({'type':'control_request','request_id':'tool-request-'+str(turn),'request':{'subtype':'mcp_message','server_name':'sitta','message':{'jsonrpc':'2.0','id':turn,'method':'tools/call','params':{'name':'sitta_write_file','arguments':args}}}})
for line in sys.stdin:
 m=json.loads(line)
 if m['type']=='control_response':
  if m['response']['request_id'].startswith('tool-request-'):
   (root/'tool-reply').write_text(json.dumps(m))
   complete(mode()=='cancel-file')
  continue
 if m['type']=='user':
  turn+=1;active=True;turn_id=m['uuid'];(root/'submitted').write_text(json.dumps(m));init()
  if mode()=='workflow':
   plan=json.loads((root/'workflow.json').read_text());final_answer=plan['text']
   if plan.get('progress'):
    mid='thinking-'+str(turn)
    def stream(event):send({'type':'stream_event','session_id':session,'user_message_uuid':turn_id,'event':event})
    stream({'type':'message_start','message':{'id':mid}})
    stream({'type':'content_block_start','index':0,'content_block':{'type':'thinking','thinking':''}})
    stream({'type':'content_block_delta','index':0,'delta':{'type':'thinking_delta','thinking':'요청한 변경을 검토하고 있습니다. '}})
    stream({'type':'content_block_delta','index':0,'delta':{'type':'thinking_delta','thinking':'검사 결과를 바탕으로 답변하겠습니다.'}})
    stream({'type':'content_block_delta','index':0,'delta':{'type':'signature_delta','signature':'must not reach host'}})
    send({'type':'assistant','session_id':session,'message':{'id':mid,'model':model,'content':[{'type':'thinking','thinking':'요청한 변경을 검토하고 있습니다. 검사 결과를 바탕으로 답변하겠습니다.','signature':'must not reach host'}]}})
    stream({'type':'content_block_stop','index':0})
    stream({'type':'message_stop'})
   if plan.get('interim'):send({'type':'stream_event','session_id':session,'event':{'delta':{'text':plan['interim']}}})
   if plan.get('write'):tool()
   else:complete()
   continue
  if mode()=='background':
   send({'type':'system','subtype':'background_tasks_changed','session_id':session,'tasks':[{'task_id':'unowned'}]});continue
  if mode() in ['hold','queued-cancel']:continue
  if mode()=='cancel-file':continue
  if mode()=='broken':print('not json',flush=True);continue
  if mode()=='oversized':print('x'*(4*1024*1024+1),flush=True);continue
  if mode()=='unsafe':
   send({'type':'assistant','session_id':'foreign','message':{'content':[{'type':'tool_use','id':'bad','name':'Bash','input':{}}]}});continue
  if mode()=='limited':
   send({'type':'rate_limit_event','rate_limit_info':{'status':'allowed','rateLimitType':'five_hour','overageStatus':'rejected','overageDisabledReason':'org_level_disabled','isUsingOverage':False,'unifiedWindows':{'five_hour':{'utilization':.9,'resetsAt':quota_epoch+3600},'seven_day':{'utilization':.2,'resetsAt':quota_epoch+604800}}}});continue
  tool();continue
 r=m['request'];name=r['subtype'];i=m['request_id']
 if mode()=='stderr':sys.stderr.write('x'*200000);sys.stderr.flush()
 if name=='initialize':reply(i,{'account':{'email':'test@example.invalid','organization':'different' if mode()=='wrong-account' else 'fixture-org','subscriptionType':'Claude Pro','apiProvider':'firstParty','apiKeySource':'env' if mode()=='apikey' else 'none'},'models':models()})
 elif name=='get_binary_version':reply(i,{'version':'2.0.0' if mode()=='old' else '2.1.286'})
 elif name=='get_hooks_listing':reply(i,{'policy':{'allDisabled':True,'policyHookCount':1 if mode()=='hooks' else 0},'safeMode':{}})
 elif name=='get_settings':reply(i,{'effective':settings,'applied':{'model':model,'effort':'low' if mode()=='effort-drift' else effort,'advisor':None,'ultracode':False}})
 elif name=='get_usage':
  if mode()=='cancel-race':
   (root/'quota-ready').touch()
   while not (root/'quota-release').exists():time.sleep(.002)
  reply(i,quota())
 elif name=='mcp_status':reply(i,{'mcpServers':[{'name':'sitta','source':'sdk','status':'connected','tools':[{'name':'sitta_read_file'},{'name':'sitta_write_file'}]}]})
 elif name=='interrupt':
  if active:
   db=sqlite3.connect(root/'tasks.sqlite');v=json.loads(db.execute('SELECT data FROM attempts ORDER BY id DESC LIMIT 1').fetchone()[0]);(root/'stop-before-interrupt').write_text(str(v['stop_requested'] is not None))
  reply(i,{'still_queued':['unexpected'] if mode()=='queued' else [],'cancelled':[turn_id] if mode()=='queued-cancel' else []})
  if mode()=='queued-cancel':active=False
  if active:
   if mode()=='cancel-file':tool()
   else:complete(True)
 else:reply(i,{})
