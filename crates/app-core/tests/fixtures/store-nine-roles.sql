PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE tasks(id INTEGER PRIMARY KEY,request TEXT NOT NULL,workspace TEXT NOT NULL,state TEXT NOT NULL,initial_delivery TEXT);
INSERT INTO tasks VALUES(1,'old task','@WORKSPACE@','"Ready"','{"state":"pending"}');
CREATE TABLE task_sequence(value INTEGER NOT NULL,reclaim_pending INTEGER NOT NULL DEFAULT 0);
INSERT INTO task_sequence VALUES(1,0);
CREATE TABLE task_trash(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),deleted_ms INTEGER NOT NULL,expires_ms INTEGER NOT NULL,purging INTEGER NOT NULL DEFAULT 0,last_cleanup_ms INTEGER NOT NULL DEFAULT 0);
CREATE TABLE attempts(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),data TEXT NOT NULL);
CREATE TABLE leases(workspace TEXT PRIMARY KEY,task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),attempt_id INTEGER NOT NULL UNIQUE REFERENCES attempts(id));
CREATE TABLE checkpoints(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),data TEXT NOT NULL);
CREATE TABLE usage(attempt_id INTEGER NOT NULL REFERENCES attempts(id),meter TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(attempt_id,meter));
CREATE TABLE speed_observations(attempt_id INTEGER NOT NULL REFERENCES attempts(id),source_id TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(attempt_id,source_id));
CREATE TABLE prompt_inputs(attempt_id INTEGER NOT NULL REFERENCES attempts(id),turn INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(attempt_id,turn));
CREATE TABLE verifications(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),data TEXT NOT NULL,valid INTEGER NOT NULL DEFAULT 1);
CREATE TABLE events(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),attempt_id INTEGER REFERENCES attempts(id),at_ms INTEGER NOT NULL,kind TEXT NOT NULL,data TEXT NOT NULL);
INSERT INTO events VALUES(1,1,NULL,1796216915563,'created','{"id":1,"request":"old task","workspace":"@WORKSPACE@","state":"Ready","team":{"id":2,"revision":1}}');
CREATE TABLE processes(attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),data TEXT NOT NULL);
CREATE TABLE provider_states(attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),data TEXT NOT NULL);
CREATE TABLE provider_snapshots(provider TEXT NOT NULL,account TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(provider,account));
CREATE TABLE account_labels(provider TEXT NOT NULL,account TEXT NOT NULL,product TEXT NOT NULL,label TEXT NOT NULL,PRIMARY KEY(provider,account,product));
CREATE TABLE task_account_labels(task_id INTEGER NOT NULL REFERENCES tasks(id),provider TEXT NOT NULL,account TEXT NOT NULL,product TEXT NOT NULL,label TEXT NOT NULL,PRIMARY KEY(task_id,provider,account,product));
CREATE TABLE git_workspaces(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),data TEXT NOT NULL);
CREATE TABLE chat_workspaces(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),data TEXT NOT NULL);
CREATE TABLE workspace_baselines(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),data TEXT NOT NULL);
INSERT INTO workspace_baselines VALUES(1,'{"captured_ms":1796216915563,"git":false,"preexisting_git_changes":[]}');
CREATE TABLE workspace_texts(hash TEXT PRIMARY KEY,text TEXT NOT NULL);
CREATE TABLE workspace_files(task_id INTEGER NOT NULL REFERENCES tasks(id),path BLOB NOT NULL,data TEXT NOT NULL,text_hash TEXT REFERENCES workspace_texts(hash),PRIMARY KEY(task_id,path));
CREATE TABLE roles(id INTEGER PRIMARY KEY AUTOINCREMENT,revision INTEGER NOT NULL,deleted INTEGER NOT NULL DEFAULT 0);
INSERT INTO roles VALUES(1,1,0);
INSERT INTO roles VALUES(2,1,0);
INSERT INTO roles VALUES(3,1,0);
INSERT INTO roles VALUES(4,2,0);
INSERT INTO roles VALUES(5,1,0);
INSERT INTO roles VALUES(6,1,0);
INSERT INTO roles VALUES(7,1,0);
INSERT INTO roles VALUES(8,1,0);
INSERT INTO roles VALUES(9,1,0);
CREATE TABLE role_revisions(role_id INTEGER NOT NULL REFERENCES roles(id),revision INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(role_id,revision));
INSERT INTO role_revisions VALUES(1,1,'{"reference":{"id":1,"revision":1},"definition":{"requires_computer_use":false,"fresh_session":false,"symbol":"compass","model":null,"effort":null,"speed":"standard","name":"Lead","instructions":"Coordinate the user''s goal in the user''s language. Choose the needed roles from the saved team without asking permission to assign them. Give clear instructions, pass results between roles, keep the plan and user decisions, and verify evidence before reporting completion. Do not ask the user to carry messages between models.","functions":[]},"tool_unavailability":null}');
INSERT INTO role_revisions VALUES(2,1,'{"reference":{"id":2,"revision":1},"definition":{"requires_computer_use":false,"fresh_session":false,"symbol":"sparkles","model":null,"effort":null,"speed":"standard","name":"Quick","instructions":"Handle small, well-defined requests promptly and report the result.","functions":[]},"tool_unavailability":null}');
INSERT INTO role_revisions VALUES(3,1,'{"reference":{"id":3,"revision":1},"definition":{"requires_computer_use":false,"fresh_session":false,"symbol":"book","model":null,"effort":null,"speed":"standard","name":"Research","instructions":"Research the question using primary sources and the available project evidence. Report useful findings, source addresses and uncertainty.","functions":[]},"tool_unavailability":null}');
INSERT INTO role_revisions VALUES(4,1,'{"reference":{"id":4,"revision":1},"definition":{"requires_computer_use":false,"fresh_session":false,"symbol":"layers","model":null,"effort":null,"speed":"standard","name":"Product","instructions":"Clarify the user''s goal, product behavior and acceptance criteria. Ask only for decisions that materially affect the result. Preserve confirmed decisions for the team.","functions":[]},"tool_unavailability":null}');
INSERT INTO role_revisions VALUES(5,1,'{"reference":{"id":5,"revision":1},"definition":{"requires_computer_use":false,"fresh_session":false,"symbol":"pen","model":null,"effort":null,"speed":"standard","name":"Design","instructions":"Design the screens and implement the frontend. Follow the project''s visual references and use real data. Ask the user first when a necessary design decision depends on their intent or preferences. Verify the result in context and report what the next role needs.","functions":[]},"tool_unavailability":null}');
INSERT INTO role_revisions VALUES(6,1,'{"reference":{"id":6,"revision":1},"definition":{"requires_computer_use":false,"fresh_session":false,"symbol":"nodes","model":null,"effort":null,"speed":"standard","name":"Architecture","instructions":"Investigate the relevant code, documents and history, then choose the structure and approach from the user''s goal and evidence.","functions":[]},"tool_unavailability":null}');
INSERT INTO role_revisions VALUES(7,1,'{"reference":{"id":7,"revision":1},"definition":{"requires_computer_use":false,"fresh_session":false,"symbol":"code","model":null,"effort":null,"speed":"standard","name":"Coding","instructions":"Implement and test the requested work, including changes handed over by Design. State what could not be verified.","functions":[]},"tool_unavailability":null}');
INSERT INTO role_revisions VALUES(8,1,'{"reference":{"id":8,"revision":1},"definition":{"requires_computer_use":false,"fresh_session":true,"symbol":"magnifying_glass","model":null,"effort":null,"speed":"standard","name":"Review","instructions":"Independently review the requested outcome and changed code in a fresh session. Verify the relevant behavior, report supported findings, and explain any remaining uncertainty.","functions":[]},"tool_unavailability":null}');
INSERT INTO role_revisions VALUES(9,1,'{"reference":{"id":9,"revision":1},"definition":{"requires_computer_use":false,"fresh_session":false,"symbol":"rocket","model":null,"effort":null,"speed":"standard","name":"Deploy","instructions":"Ship the requested change using the project''s release steps and tools. Before shipping, confirm that the required build, tests and checks pass on the exact version you deploy, and know how to roll it back. Before an irreversible step, such as a production deploy, a data migration, publishing a release or deleting data, state what will happen and get the user''s confirmation. After deploying, verify the live result from the platform''s own output, such as the published URL, version and health; with Sites, report the URL and version from the Sites result. A successful command alone does not establish a successful deployment. If the result fails, roll back. Report what was deployed, where, and what could not be verified.","functions":[]},"tool_unavailability":null}');
INSERT INTO role_revisions VALUES(4,2,'{"reference":{"id":4,"revision":2},"definition":{"requires_computer_use":false,"fresh_session":false,"symbol":"layers","model":null,"effort":null,"speed":"standard","name":"Product","instructions":"Write the acceptance criteria the way our team does.","functions":[]},"tool_unavailability":null}');
CREATE TABLE teams(id INTEGER PRIMARY KEY AUTOINCREMENT,revision INTEGER NOT NULL,deleted INTEGER NOT NULL DEFAULT 0,ad_hoc INTEGER NOT NULL DEFAULT 0);
INSERT INTO teams VALUES(1,2,0,0);
INSERT INTO teams VALUES(2,1,0,0);
INSERT INTO teams VALUES(3,1,0,0);
INSERT INTO teams VALUES(4,1,0,0);
CREATE TABLE team_revisions(team_id INTEGER NOT NULL REFERENCES teams(id),revision INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(team_id,revision));
INSERT INTO team_revisions VALUES(1,1,'{"orchestrator":"orchestrator","role_bindings":[{"id":"orchestrator","role":{"id":1,"revision":1},"required":false,"functions":[]},{"id":"product","role":{"id":4,"revision":1},"required":false,"functions":[]},{"id":"design","role":{"id":5,"revision":1},"required":false,"functions":[]},{"id":"architecture","role":{"id":6,"revision":1},"required":false,"functions":[]},{"id":"implementation","role":{"id":7,"revision":1},"required":false,"functions":[]},{"id":"verification","role":{"id":8,"revision":1},"required":false,"functions":[]}],"name":"Product build","instructions":"Use the roles needed for the request. Preserve progress and verify the result."}');
INSERT INTO team_revisions VALUES(2,1,'{"orchestrator":"orchestrator","role_bindings":[{"id":"orchestrator","role":{"id":1,"revision":1},"required":false,"functions":[]},{"id":"implementation","role":{"id":7,"revision":1},"required":false,"functions":[]},{"id":"verification","role":{"id":8,"revision":1},"required":false,"functions":[]}],"name":"Bug fix","instructions":"Use the roles needed for the request. Preserve progress and verify the result."}');
INSERT INTO team_revisions VALUES(3,1,'{"orchestrator":"orchestrator","role_bindings":[{"id":"orchestrator","role":{"id":1,"revision":1},"required":false,"functions":[]},{"id":"design","role":{"id":5,"revision":1},"required":false,"functions":[]},{"id":"implementation","role":{"id":7,"revision":1},"required":false,"functions":[]},{"id":"verification","role":{"id":8,"revision":1},"required":false,"functions":[]}],"name":"Design pass","instructions":"Use the roles needed for the request. Preserve progress and verify the result."}');
INSERT INTO team_revisions VALUES(4,1,'{"orchestrator":"orchestrator","role_bindings":[{"id":"orchestrator","role":{"id":1,"revision":1},"required":false,"functions":[]},{"id":"research","role":{"id":3,"revision":1},"required":false,"functions":[]},{"id":"verification","role":{"id":8,"revision":1},"required":false,"functions":[]}],"name":"Research","instructions":"Use the roles needed for the request. Preserve progress and verify the result."}');
INSERT INTO team_revisions VALUES(1,2,'{"orchestrator":"orchestrator","role_bindings":[{"id":"orchestrator","role":{"id":1,"revision":1},"required":false,"functions":[]},{"id":"product","role":{"id":4,"revision":2},"required":false,"functions":[]},{"id":"design","role":{"id":5,"revision":1},"required":false,"functions":[]},{"id":"architecture","role":{"id":6,"revision":1},"required":false,"functions":[]},{"id":"implementation","role":{"id":7,"revision":1},"required":false,"functions":[]},{"id":"verification","role":{"id":8,"revision":1},"required":false,"functions":[]}],"name":"Product build","instructions":"Use the roles needed for the request. Preserve progress and verify the result."}');
CREATE TABLE team_default(singleton INTEGER PRIMARY KEY CHECK(singleton=1),team_id INTEGER NOT NULL REFERENCES teams(id));
INSERT INTO team_default VALUES(1,1);
CREATE TABLE team_roles(team_id INTEGER NOT NULL REFERENCES teams(id),role_id INTEGER NOT NULL REFERENCES roles(id),PRIMARY KEY(team_id,role_id));
INSERT INTO team_roles VALUES(2,1);
INSERT INTO team_roles VALUES(2,7);
INSERT INTO team_roles VALUES(2,8);
INSERT INTO team_roles VALUES(3,1);
INSERT INTO team_roles VALUES(3,5);
INSERT INTO team_roles VALUES(3,7);
INSERT INTO team_roles VALUES(3,8);
INSERT INTO team_roles VALUES(4,1);
INSERT INTO team_roles VALUES(4,3);
INSERT INTO team_roles VALUES(4,8);
INSERT INTO team_roles VALUES(1,1);
INSERT INTO team_roles VALUES(1,4);
INSERT INTO team_roles VALUES(1,5);
INSERT INTO team_roles VALUES(1,6);
INSERT INTO team_roles VALUES(1,7);
INSERT INTO team_roles VALUES(1,8);
CREATE TABLE task_teams(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),team_id INTEGER NOT NULL,revision INTEGER NOT NULL,FOREIGN KEY(team_id,revision) REFERENCES team_revisions(team_id,revision));
INSERT INTO task_teams VALUES(1,2,1);
CREATE TABLE orchestrations(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),revision INTEGER NOT NULL,data TEXT NOT NULL);
CREATE TABLE task_limits(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),data TEXT NOT NULL);
CREATE TABLE task_model_changes(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),role TEXT NOT NULL,data TEXT NOT NULL);
CREATE TABLE task_quota_grants(task_id INTEGER NOT NULL REFERENCES tasks(id),model TEXT NOT NULL,window TEXT NOT NULL,resets_ms INTEGER NOT NULL,PRIMARY KEY(task_id,model,window));
CREATE TABLE agent_tools(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),attempt_id INTEGER NOT NULL REFERENCES attempts(id),turn_id TEXT NOT NULL,item_id TEXT NOT NULL,data TEXT NOT NULL,UNIQUE(attempt_id,turn_id,item_id));
CREATE TABLE user_messages(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),client_id TEXT NOT NULL,at_ms INTEGER NOT NULL,text TEXT NOT NULL,reply_to INTEGER,question TEXT,context_bytes INTEGER NOT NULL,status TEXT NOT NULL CHECK(status IN ('pending','applied','cancelled')),delivery TEXT,delivered_ms INTEGER,delivered_attempt_id INTEGER,deleted INTEGER NOT NULL DEFAULT 0, to_attempt INTEGER,UNIQUE(task_id,client_id));
CREATE TABLE timeline_meta(identity TEXT NOT NULL);
INSERT INTO timeline_meta VALUES('38737b436946a07bde16951115a659b6');
CREATE TABLE timeline_heads(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),seq INTEGER NOT NULL DEFAULT 0,omitted INTEGER NOT NULL DEFAULT 0,prior_history INTEGER NOT NULL DEFAULT 0,capture_open INTEGER NOT NULL DEFAULT 0,capture_start_seq INTEGER NOT NULL DEFAULT 0);
INSERT INTO timeline_heads VALUES(1,1,0,0,0,0);
CREATE TABLE timeline_entries(task_id INTEGER NOT NULL REFERENCES tasks(id),seq INTEGER NOT NULL,at_ms INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(task_id,seq)) WITHOUT ROWID;
INSERT INTO timeline_entries VALUES(1,1,1796216915563,'{"payload":{"kind":"task_requested"},"seq":1,"at_ms":1796216915563,"source":null,"kind":"task","text":"Task request","detail":"old task","reference":null,"truncated":false}');
CREATE TABLE task_report_revisions(task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,revision INTEGER NOT NULL);
INSERT INTO task_report_revisions VALUES(1,2);
CREATE TABLE task_details(task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,title TEXT,archived INTEGER NOT NULL DEFAULT 0,plan TEXT, chat INTEGER NOT NULL DEFAULT 0);
CREATE TABLE task_settings(task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,data TEXT NOT NULL);
CREATE TABLE automatic_role_models(role_id INTEGER PRIMARY KEY REFERENCES roles(id),revision INTEGER NOT NULL);
CREATE TABLE lease_holders(attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id) ON DELETE CASCADE,task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE);
CREATE TABLE role_stop_requests(attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id) ON DELETE CASCADE,task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE);
CREATE TABLE task_stop_reasons(task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,data TEXT NOT NULL, retryable INTEGER NOT NULL DEFAULT 0, detail TEXT);
CREATE TABLE git_workspace_retries(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,previous TEXT NOT NULL);
CREATE TABLE attachments(id TEXT PRIMARY KEY,task_id INTEGER REFERENCES tasks(id) ON DELETE CASCADE,draft_id TEXT,data TEXT NOT NULL);
CREATE TABLE initial_attachments(task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,attachment_id TEXT NOT NULL REFERENCES attachments(id) ON DELETE CASCADE,PRIMARY KEY(task_id,attachment_id));
CREATE TABLE thread_heads(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),revision INTEGER NOT NULL DEFAULT 0,total INTEGER NOT NULL DEFAULT 0,context TEXT NOT NULL);
INSERT INTO thread_heads VALUES(1,1,1,'{"task":{"initial_delivery":{"state":"pending","delivered_ms":null,"attempt_id":null},"id":1,"request":"old task","request_truncated":false,"state":"Ready"},"lead_role":"orchestrator","running":false,"question":null,"history_gap":false,"changes_revision":0}');
CREATE TABLE thread_rows(task_id INTEGER NOT NULL REFERENCES tasks(id),id TEXT NOT NULL,ordinal INTEGER NOT NULL,attempt_id INTEGER,segment INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(task_id,id)) WITHOUT ROWID;
INSERT INTO thread_rows VALUES(1,'event-1',1,NULL,1,'{"id":"event-1","kind":"task","text":"Task request","detail":"old task","reference":null,"attemptID":null,"model":null,"provider":null,"payload":{"kind":"task_requested"},"startedMs":null,"endedMs":null,"status":null,"partial":false,"truncated":false,"lastSequence":1,"parts":{},"bytes":0,"outputMs":null}');
CREATE TABLE thread_facts(task_id INTEGER NOT NULL REFERENCES tasks(id),kind TEXT NOT NULL,id INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(task_id,kind,id)) WITHOUT ROWID;
CREATE TABLE thread_items(task_id INTEGER NOT NULL REFERENCES tasks(id),id TEXT NOT NULL,ordinal INTEGER NOT NULL,revision INTEGER NOT NULL,unit TEXT NOT NULL,data TEXT,PRIMARY KEY(task_id,id)) WITHOUT ROWID;
INSERT INTO thread_items VALUES(1,'event-1',1,1,'row-event-1','{"value":{"user":{"id":"event-1","text":"old task","delivery":"Not started"}},"summary_text":null,"render":{"replies":{},"role":null,"activity":[],"work":{},"files":[],"streaming":false}}');
CREATE TABLE record_book(attempt_id INTEGER PRIMARY KEY,data TEXT NOT NULL);
CREATE TABLE blocking_problems(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,data TEXT NOT NULL);
CREATE TABLE orchestration_facts(task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,action,question,active,pr_open,pull_requests,title,workspace_conflict,paused);
INSERT INTO sqlite_sequence VALUES('roles',9);
INSERT INTO sqlite_sequence VALUES('teams',4);
CREATE TRIGGER task_sequence_insert AFTER INSERT ON tasks BEGIN UPDATE task_sequence SET value=max(value,NEW.id); END;
CREATE TRIGGER report_tasks_INSERT AFTER INSERT ON tasks BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT new.id,1 WHERE new.id IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_tasks_UPDATE AFTER UPDATE ON tasks WHEN (old.request IS NOT new.request OR old.workspace IS NOT new.workspace OR old.state IS NOT new.state) OR old.id IS NOT new.id BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT new.id,1 WHERE new.id IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                INSERT INTO task_report_revisions(task_id,revision) SELECT old.id,1 WHERE old.id IS NOT NULL AND old.id IS NOT new.id ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                END;
CREATE TRIGGER report_task_account_labels_INSERT AFTER INSERT ON task_account_labels BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT new.task_id,1 WHERE new.task_id IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_task_account_labels_UPDATE AFTER UPDATE ON task_account_labels WHEN (old.provider IS NOT new.provider OR old.account IS NOT new.account OR old.product IS NOT new.product OR old.label IS NOT new.label) OR old.task_id IS NOT new.task_id BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT new.task_id,1 WHERE new.task_id IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                INSERT INTO task_report_revisions(task_id,revision) SELECT old.task_id,1 WHERE old.task_id IS NOT NULL AND old.task_id IS NOT new.task_id ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                END;
CREATE TRIGGER report_task_account_labels_DELETE AFTER DELETE ON task_account_labels BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT old.task_id,1 WHERE old.task_id IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_task_teams_INSERT AFTER INSERT ON task_teams BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT new.task_id,1 WHERE new.task_id IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_task_teams_UPDATE AFTER UPDATE ON task_teams WHEN (old.team_id IS NOT new.team_id OR old.revision IS NOT new.revision) OR old.task_id IS NOT new.task_id BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT new.task_id,1 WHERE new.task_id IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                INSERT INTO task_report_revisions(task_id,revision) SELECT old.task_id,1 WHERE old.task_id IS NOT NULL AND old.task_id IS NOT new.task_id ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                END;
CREATE TRIGGER report_task_teams_DELETE AFTER DELETE ON task_teams BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT old.task_id,1 WHERE old.task_id IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_attempts_INSERT AFTER INSERT ON attempts BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT new.task_id,1 WHERE new.task_id IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_attempts_UPDATE AFTER UPDATE ON attempts WHEN (old.task_id IS NOT new.task_id OR old.data IS NOT new.data) OR old.task_id IS NOT new.task_id BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT new.task_id,1 WHERE new.task_id IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                INSERT INTO task_report_revisions(task_id,revision) SELECT old.task_id,1 WHERE old.task_id IS NOT NULL AND old.task_id IS NOT new.task_id ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                END;
CREATE TRIGGER report_attempts_DELETE AFTER DELETE ON attempts BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT old.task_id,1 WHERE old.task_id IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_usage_INSERT AFTER INSERT ON usage BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=new.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=new.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_usage_UPDATE AFTER UPDATE ON usage WHEN (old.data IS NOT new.data) OR (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT (SELECT task_id FROM attempts WHERE id=new.attempt_id) BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=new.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=new.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=old.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT NULL AND (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT (SELECT task_id FROM attempts WHERE id=new.attempt_id) ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                END;
CREATE TRIGGER report_usage_DELETE AFTER DELETE ON usage BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=old.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_speed_observations_INSERT AFTER INSERT ON speed_observations BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=new.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=new.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_speed_observations_UPDATE AFTER UPDATE ON speed_observations WHEN (old.data IS NOT new.data) OR (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT (SELECT task_id FROM attempts WHERE id=new.attempt_id) BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=new.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=new.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=old.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT NULL AND (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT (SELECT task_id FROM attempts WHERE id=new.attempt_id) ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                END;
CREATE TRIGGER report_speed_observations_DELETE AFTER DELETE ON speed_observations BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=old.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_prompt_inputs_INSERT AFTER INSERT ON prompt_inputs BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=new.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=new.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_prompt_inputs_UPDATE AFTER UPDATE ON prompt_inputs WHEN (old.data IS NOT new.data) OR (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT (SELECT task_id FROM attempts WHERE id=new.attempt_id) BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=new.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=new.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=old.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT NULL AND (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT (SELECT task_id FROM attempts WHERE id=new.attempt_id) ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                END;
CREATE TRIGGER report_prompt_inputs_DELETE AFTER DELETE ON prompt_inputs BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=old.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_provider_states_INSERT AFTER INSERT ON provider_states BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=new.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=new.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_provider_states_UPDATE AFTER UPDATE ON provider_states WHEN (CASE WHEN json_valid(old.data) AND json_valid(new.data) THEN json_extract(old.data,'$.turns_started','$.protocol_failed') IS NOT json_extract(new.data,'$.turns_started','$.protocol_failed') ELSE old.data IS NOT new.data END) OR (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT (SELECT task_id FROM attempts WHERE id=new.attempt_id) BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=new.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=new.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=old.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT NULL AND (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT (SELECT task_id FROM attempts WHERE id=new.attempt_id) ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                END;
CREATE TRIGGER report_provider_states_DELETE AFTER DELETE ON provider_states BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=old.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_processes_INSERT AFTER INSERT ON processes BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=new.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=new.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER report_processes_UPDATE AFTER UPDATE ON processes WHEN (CASE WHEN json_valid(old.data) AND json_valid(new.data) THEN json_extract(old.data,'$.phase') IS NOT json_extract(new.data,'$.phase') ELSE old.data IS NOT new.data END) OR (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT (SELECT task_id FROM attempts WHERE id=new.attempt_id) BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=new.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=new.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=old.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT NULL AND (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT (SELECT task_id FROM attempts WHERE id=new.attempt_id) ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                END;
CREATE TRIGGER report_processes_DELETE AFTER DELETE ON processes BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT (SELECT task_id FROM attempts WHERE id=old.attempt_id),1 WHERE (SELECT task_id FROM attempts WHERE id=old.attempt_id) IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                
                END;
CREATE TRIGGER orchestration_facts_insert AFTER INSERT ON orchestrations BEGIN INSERT INTO orchestration_facts(task_id,action,question,active,pr_open,pull_requests,title,workspace_conflict,paused) SELECT task_id,json_extract(d,'$.action.kind'),json_extract(d,'$.action.question'),
    json_type(d,'$.active') IS NOT NULL AND json_type(d,'$.active')!='null',
    EXISTS(SELECT 1 FROM json_each(d,'$.pull_requests') WHERE json_extract(value,'$.state')='open'),
    json_extract(d,'$.pull_requests'),json_extract(d,'$.title'),
    json_extract(d,'$.workspace_conflict') IS NOT NULL,
    coalesce(json_type(d,'$.paused_for')='integer',0) FROM (SELECT NEW.task_id AS task_id,CASE WHEN json_valid(NEW.data) THEN NEW.data END AS d) WHERE true ON CONFLICT(task_id) DO UPDATE SET action=excluded.action,question=excluded.question,active=excluded.active,pr_open=excluded.pr_open,pull_requests=excluded.pull_requests,title=excluded.title,workspace_conflict=excluded.workspace_conflict,paused=excluded.paused WHERE action IS NOT excluded.action OR question IS NOT excluded.question OR active IS NOT excluded.active OR pr_open IS NOT excluded.pr_open OR pull_requests IS NOT excluded.pull_requests OR title IS NOT excluded.title OR workspace_conflict IS NOT excluded.workspace_conflict OR paused IS NOT excluded.paused; END;
CREATE TRIGGER orchestration_facts_update AFTER UPDATE OF data ON orchestrations BEGIN INSERT INTO orchestration_facts(task_id,action,question,active,pr_open,pull_requests,title,workspace_conflict,paused) SELECT task_id,json_extract(d,'$.action.kind'),json_extract(d,'$.action.question'),
    json_type(d,'$.active') IS NOT NULL AND json_type(d,'$.active')!='null',
    EXISTS(SELECT 1 FROM json_each(d,'$.pull_requests') WHERE json_extract(value,'$.state')='open'),
    json_extract(d,'$.pull_requests'),json_extract(d,'$.title'),
    json_extract(d,'$.workspace_conflict') IS NOT NULL,
    coalesce(json_type(d,'$.paused_for')='integer',0) FROM (SELECT NEW.task_id AS task_id,CASE WHEN json_valid(NEW.data) THEN NEW.data END AS d) WHERE true ON CONFLICT(task_id) DO UPDATE SET action=excluded.action,question=excluded.question,active=excluded.active,pr_open=excluded.pr_open,pull_requests=excluded.pull_requests,title=excluded.title,workspace_conflict=excluded.workspace_conflict,paused=excluded.paused WHERE action IS NOT excluded.action OR question IS NOT excluded.question OR active IS NOT excluded.active OR pr_open IS NOT excluded.pr_open OR pull_requests IS NOT excluded.pull_requests OR title IS NOT excluded.title OR workspace_conflict IS NOT excluded.workspace_conflict OR paused IS NOT excluded.paused; END;
CREATE TRIGGER orchestration_facts_delete AFTER DELETE ON orchestrations BEGIN
            DELETE FROM orchestration_facts WHERE task_id=OLD.task_id; END;
CREATE INDEX task_trash_expiry ON task_trash(expires_ms);
CREATE INDEX attempts_task ON attempts(task_id,id);
CREATE INDEX checkpoints_task ON checkpoints(task_id,id);
CREATE INDEX events_task ON events(task_id,id);
CREATE INDEX events_attempt_kind ON events(attempt_id,kind,id) WHERE attempt_id IS NOT NULL;
CREATE INDEX workspace_files_text ON workspace_files(text_hash);
CREATE INDEX role_teams ON team_roles(role_id,team_id);
CREATE INDEX task_model_changes_role ON task_model_changes(task_id,role,id);
CREATE INDEX agent_tools_task ON agent_tools(task_id,id);
CREATE INDEX user_messages_pending ON user_messages(task_id,status,id);
CREATE INDEX user_messages_task ON user_messages(task_id,id);
CREATE INDEX timeline_chapters ON timeline_entries(task_id,json_extract(data,'$.source.attempt_id'),json_extract(data,'$.payload.kind'),seq) WHERE json_extract(data,'$.payload.kind') IN ('assignment','transition');
CREATE INDEX lease_holders_task ON lease_holders(task_id,attempt_id);
CREATE INDEX events_terminal ON events(kind,json_extract(data,'$.id'),at_ms) WHERE kind IN ('terminal_opened','terminal_closed');
CREATE INDEX agent_tools_running ON agent_tools(task_id,id) WHERE json_extract(data,'$.status')='Running';
CREATE INDEX checkpoints_restore ON checkpoints(task_id,id) WHERE json_extract(data,'$.workspace_snapshot.restore') IS NOT NULL;
CREATE INDEX attachments_task ON attachments(task_id);
CREATE INDEX thread_rows_order ON thread_rows(task_id,ordinal);
CREATE INDEX thread_rows_attempt ON thread_rows(task_id,attempt_id,ordinal);
CREATE INDEX thread_rows_streaming ON thread_rows(task_id,attempt_id) WHERE json_extract(data,'$.status')='streaming';
CREATE INDEX thread_rows_questions ON thread_rows(task_id,attempt_id,ordinal) WHERE json_extract(data,'$.payload.kind')='role_question';
CREATE INDEX thread_chapter_roles ON thread_facts(task_id,json_extract(data,'$.source.role'),json_extract(data,'$.started_ms'),id) WHERE kind='chapter';
CREATE INDEX thread_conversations ON thread_facts(task_id) WHERE kind='chapter' AND json_extract(data,'$.source.function')='__lead_conversation';
CREATE INDEX thread_question_replies ON thread_facts(task_id,json_extract(data,'$.question_for')) WHERE kind='chapter';
CREATE INDEX thread_items_order ON thread_items(task_id,ordinal) WHERE data IS NOT NULL;
CREATE INDEX thread_items_revision ON thread_items(task_id,revision);
CREATE INDEX thread_items_unit ON thread_items(task_id,unit);
CREATE INDEX blocking_problems_task ON blocking_problems(task_id);
COMMIT;
