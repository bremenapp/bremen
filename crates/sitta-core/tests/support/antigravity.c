/* Offline protocol peer. Native code lets the real Gemini sandbox stay enabled.
 * This does not implement a model or contact a provider. Only ASCII fixture
 * strings are decoded; production framing and file tools remain in sitta-core. */
#include <ctype.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <limits.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static char mode_path[PATH_MAX], mode[64], marker[PATH_MAX];
static const char *schema;
static unsigned turn;

static void read_mode(void) {
    FILE *f = fopen(mode_path, "r");
    mode[0] = '\0';
    if (f) { (void)fgets(mode, sizeof(mode), f); fclose(f); }
}

static int field(const char *json, const char *name, char *out, size_t size) {
    char key[80];
    snprintf(key, sizeof(key), "\"%s\"", name);
    const char *p = strstr(json, key);
    out[0] = '\0';
    if (!p) return 0;
    p += strlen(key);
    while (isspace((unsigned char)*p)) p++;
    if (*p++ != ':') return 0;
    while (isspace((unsigned char)*p)) p++;
    if (*p++ != '"') return 0;
    size_t n = 0;
    while (*p && *p != '"' && n + 1 < size) {
        char c = *p++;
        if (c == '\\') {
            c = *p++;
            if (c == 'n') c = '\n';
            else if (c != '\\' && c != '"') return 0;
        }
        out[n++] = c;
    }
    out[n] = '\0';
    return *p == '"';
}

static void workflow_file(const char *name, char *out, size_t size, const char *fallback) {
    char path[PATH_MAX];
    strlcpy(path, mode_path, sizeof(path));
    char *slash = strrchr(path, '/');
    if (!slash) exit(2);
    slash[1] = '\0';
    strlcat(path, name, sizeof(path));
    FILE *f = fopen(path, "r");
    if (!f) { strlcpy(out, fallback, size); return; }
    size_t n = fread(out, 1, size - 1, f);
    out[n] = '\0'; fclose(f);
}

static void result(const char *status, const char *actions) {
    char summary[131072];
    strlcpy(summary, "\"fixture\"", sizeof(summary));
    if (!strcmp(mode, "workflow")) workflow_file("workflow-summary.json", summary, sizeof(summary), "\"fixture\"");
    printf("{\"event\":\"result\",\"result\":{\"conversation_id\":\"fixture-session\","
           "\"status\":\"%s\",\"num_turns\":%u,\"json_schema\":%s,"
           "\"structured_output\":{\"actions\":%s,\"summary\":%s,\"progress\":\"File proposal prepared.\"}",
           status, turn, schema, actions, summary);
    if (strcmp(mode, "no-usage")) printf(",\"usage\":{\"input_tokens\":%u,\"output_tokens\":%u,"
           "\"cache_read_tokens\":0,\"thinking_tokens\":0,\"total_tokens\":%u}}}\n",
           turn * 100, turn * 10, turn * 110);
    else puts("}}");
}

int main(int argc, char **argv) {
    const char *root = NULL, *prompt = NULL;
    snprintf(mode_path, sizeof(mode_path), "%s", argv[0]);
    char *slash = strrchr(mode_path, '/');
    if (!slash) return 2;
    *slash = '\0';
    strlcat(mode_path, "/mode", sizeof(mode_path));
    read_mode();
    /* Report requests over loopback: the metadata sandbox correctly forbids fixture-root writes. */
    char trace_path[PATH_MAX];
    strlcpy(trace_path, mode_path, sizeof(trace_path));
    *strrchr(trace_path, '/') = '\0';
    strlcat(trace_path, "/metadata-trace-port", sizeof(trace_path));
    FILE *trace = fopen(trace_path, "r");
    if (trace) {
        unsigned port = 0;
        if (fscanf(trace, "%u", &port) == 1) {
            const char *request = "unexpected";
            for (int i = 1; i < argc; i++) {
                if (!strcmp(argv[i], "-p") && i + 1 < argc) request = argv[i + 1];
                if (!strcmp(argv[i], "--version")) request = "--version";
            }
            int fd = socket(AF_INET, SOCK_DGRAM, 0);
            struct sockaddr_in address = {0};
            address.sin_family = AF_INET;
            address.sin_port = htons((unsigned short)port);
            address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
            if (fd >= 0) {
                sendto(fd, request, strlen(request), 0, (struct sockaddr *)&address, sizeof(address));
                close(fd);
            }
        }
        fclose(trace);
    }
    if (argc == 2 && !strcmp(argv[1], "update")) {
        char updater[4096];
        strlcpy(updater, mode_path, sizeof(updater));
        *strrchr(updater, '/') = '\0';
        strlcat(updater, "/cli_update.py", sizeof(updater));
        execl("/usr/bin/python3", "python3", updater, NULL);
        return 127;
    }
    setvbuf(stdout, NULL, _IONBF, 0);
    for (int i = 1; i < argc; i++) {
        if (!strncmp(argv[i], "--gemini_dir=", 13)) root = argv[i] + 13;
        if (!strcmp(argv[i], "--version")) { puts(!strncmp(mode, "version-", 8) ? mode + 8 : "1.2.14"); return 0; }
        if (!strcmp(argv[i], "--json-schema") && i + 1 < argc) schema = argv[++i];
        if (!strcmp(argv[i], "-p") && i + 1 < argc) prompt = argv[++i];
    }
    if (!root) return 2;
    if (prompt) {
        char trace[PATH_MAX];
        snprintf(trace, sizeof(trace), "%s/metadata-requests", root);
        FILE *log = fopen(trace, "a");
        if (log) { fprintf(log, "%s\n", prompt); fclose(log); }
    }
    snprintf(marker, sizeof(marker), "%s/quota-high", root);
    fprintf(stderr, "I1001 00:00:00.000001 123 server_oauth.go:%d] applyAuthResult: email=fixture@example.test, authMethod=%s, quotaProject=\n", !strcmp(mode, "version-1.4.0") ? 224 : 198, !strcmp(mode, "api-auth") ? "api" : "consumer");
    if (!strcmp(argv[argc - 1], "models")) {
        if (strcmp(mode, "all-invalid-models")) puts("gemini-fixture\tOffline fixture");
        if (!strcmp(mode, "duplicate-models")) puts("gemini-fixture\tSame model, another display label");
        if (!strcmp(mode, "invalid-models") || !strcmp(mode, "mixed-models") || !strcmp(mode, "all-invalid-models")) puts("gemini-invalid/id\tInvalid identifier");
        if (!strcmp(mode, "mixed-models")) puts("claude-fixture\tOther provider");
        return 0;
    }
    if (prompt && !strcmp(prompt, "/config")) {
        char gate[PATH_MAX], settings_path[PATH_MAX], settings[4096] = {0};
        snprintf(settings_path, sizeof(settings_path), "%s/antigravity-cli/settings.json", root);
        FILE *settings_file = fopen(settings_path, "r");
        if (!settings_file) return 2;
        fread(settings, 1, sizeof(settings)-1, settings_file);
        fclose(settings_file);
        const char *credits = strstr(settings, "\"useG1Credits\":true") ? "true" : "false";
        if (!strcmp(mode, "credits-mismatch")) credits = !strcmp(credits, "true") ? "false" : "true";
        snprintf(gate, sizeof(gate), "%s/config/gate.sh", root);
        printf("{\"status\":\"SUCCESS\",\"num_turns\":0,\"command\":{\"name\":\"config\",\"data\":{\"config\":{\"useG1Credits\":%s,\"enableTerminalSandbox\":%s,\"toolPermission\":\"strict\",\"modelProvider\":\"\",\"allowNonWorkspaceAccess\":false,\"permissions\":{\"deny\":[%s\"mcp(*)\",\"execute_url(*)\"]}}}}}", credits, !strcmp(mode, "terminal-sandbox") ? "true" : "false", access(gate, F_OK) ? "\"command(*)\",\"unsandboxed(*)\",\"write_file(*)\",\"read_url(*)\"," : "");
        puts("");
        return 0;
    }
    if (prompt && !strcmp(prompt, "/usage")) {
        const double left = !strcmp(mode, "high") || !access(marker, F_OK) ? .1 : .9;
        if (!strcmp(mode, "two-groups")) {
            puts("{\"status\":\"SUCCESS\",\"num_turns\":0,\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[{\"name\":\"Gemini Models\",\"buckets\":[{\"id\":\"gemini-weekly\",\"window\":\"weekly\",\"remaining_fraction\":0.9,\"reset_time\":\"2030-01-08T00:00:00Z\"}]},{\"name\":\"Claude and GPT models\",\"buckets\":[{\"id\":\"3p-weekly\",\"window\":\"weekly\",\"remaining_fraction\":0.9,\"reset_time\":\"2030-01-08T00:00:00Z\"}]}]}}}");
        } else if (!strcmp(mode, "new-window")) {
            puts("{\"status\":\"SUCCESS\",\"num_turns\":0,\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[{\"name\":\"Gemini Models\",\"buckets\":[{\"id\":\"gemini-weekly\",\"window\":\"weekly\",\"remaining_fraction\":0.9,\"reset_time\":\"2030-01-08T00:00:00Z\"},{\"id\":\"daily\",\"window\":\"daily\",\"remaining_fraction\":0.8,\"reset_time\":\"2030-01-08T00:00:00Z\"}]}]}}}");
        } else if (!strcmp(mode, "unknown-group")) {
            puts("{\"status\":\"SUCCESS\",\"num_turns\":0,\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[{\"name\":\"Unknown models\",\"buckets\":[{\"id\":\"unknown-weekly\",\"window\":\"weekly\",\"remaining_fraction\":0.9,\"reset_time\":\"2030-01-08T00:00:00Z\"}]}]}}}");
        } else if (!strcmp(mode, "empty-quota")) {
            puts("{\"status\":\"SUCCESS\",\"num_turns\":0,\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[]}}}");
        } else {
            printf("{\"status\":\"SUCCESS\",\"num_turns\":0,\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[{\"name\":\"Gemini Models\",\"buckets\":[{\"id\":\"gemini-weekly\",\"window\":\"weekly\",\"remaining_fraction\":%.1f,\"reset_time\":\"2030-01-08T00:00:00Z\"}]}]}}}\n", left);
        }
        return 0;
    }
    char native_gate[PATH_MAX];
    snprintf(native_gate, sizeof(native_gate), "%s/config/gate.sh", root);
    int native = !access(native_gate, F_OK);
    if (native || (prompt && !strcmp(prompt, "/hooks"))) {
        char script[PATH_MAX];
        strlcpy(script, mode_path, sizeof(script));
        char *end = strrchr(script, '/');
        strlcpy(end + 1, "antigravity_native.py", sizeof(script) - (size_t)(end + 1 - script));
        char **args = calloc((size_t)argc + 4, sizeof(char *));
        if (!args) return 2;
        args[0] = "/usr/bin/python3"; args[1] = "-I"; args[2] = "-u"; args[3] = script;
        for (int i = 1; i < argc; i++) args[i + 3] = argv[i];
        execv(args[0], args);
        return 2;
    }
    if (!schema) schema = "null";
    sigset_t mask;
    sigemptyset(&mask); sigaddset(&mask, SIGINT);
    if (sigprocmask(SIG_BLOCK, &mask, NULL)) return 2;
    printf("{\"event\":\"init\",\"conversation_id\":\"fixture-session\",\"init\":{\"model\":\"gemini-fixture\",\"agent\":\"sitta\",\"permission_mode\":\"strict\",\"cwd\":\"%s/workspace\",\"json_schema\":%s}}\n", root, schema);
    char *line = NULL;
    size_t capacity = 0;
    while (getline(&line, &capacity, stdin) >= 0) {
        turn++;
        read_mode();
        if (!strcmp(mode, "early-eof") || !strcmp(mode, "truncated-eof")) {
            if (!strcmp(mode, "truncated-eof")) fputs("{\"event\":", stdout);
            free(line);
            return 0;
        }
        if (!strcmp(mode, "workflow")) {
            puts("{\"event\":\"step_update\",\"step_update\":{\"conversation_id\":\"fixture-session\",\"step_index\":0,\"state\":\"DONE\",\"step_type\":\"agent_response\",\"text_delta\":\"<thinking>must not reach display</thinking> {control JSON}\"}}");
            char actions[131072];
            if (turn == 1) workflow_file("workflow-actions.json", actions, sizeof(actions), "[]");
            else strlcpy(actions, "[]", sizeof(actions));
            result("SUCCESS", actions);
            continue;
        }
        if (!strcmp(mode, "unsafe")) {
            puts("{\"event\":\"step_update\",\"step_update\":{\"conversation_id\":\"fixture-session\",\"step_type\":\"command\",\"tool_name\":\"execute\"}}");
            continue;
        }
        if (!strcmp(mode, "hold")) {
            puts("{\"event\":\"step_update\",\"step_update\":{\"conversation_id\":\"fixture-session\",\"step_type\":\"agent_response\",\"text_delta\":\"waiting\"}}");
            int signal;
            if (sigwait(&mask, &signal)) return 2;
            result("INTERRUPTED", "[]");
            continue;
        }
        if (!strcmp(mode, "limited")) {
            FILE *f = fopen(marker, "w");
            if (!f) return 2;
            fclose(f);
        }
        if (turn == 1 || !strcmp(mode, "limited")) {
            result("SUCCESS", "[{\"name\":\"sitta_read_file\",\"path\":\"result.txt\",\"content\":null,\"expected_sha256\":null}]");
        } else if (turn == 2) {
            char message[16384], content[256], hash[80], actions[1024], expected[84];
            if (!field(line, "content", message, sizeof(message))) return 2;
            field(message, "content", content, sizeof(content));
            if (field(message, "sha256", hash, sizeof(hash))) snprintf(expected, sizeof(expected), "\"%s\"", hash);
            else strlcpy(expected, "null", sizeof(expected));
            for (const char *p = content; *p; p++) if (!isalpha((unsigned char)*p) && *p != '|') return 2;
            snprintf(actions, sizeof(actions), "[{\"name\":\"sitta_write_file\",\"path\":\"result.txt\",\"content\":\"%s|antigravity\",\"expected_sha256\":%s}]", content, expected);
            result("SUCCESS", actions);
        } else result("SUCCESS", "[]");
    }
    free(line);
    return 0;
}
