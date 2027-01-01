"""Stands in for `claude -p` with stream-json both ways, in tests. Each message makes it
edit a file in its working folder and ask to run one command. A message with SPLIT in it
makes it use the app's create_task tool first; one with SLOW keeps it busy until it's
told to stop, one with HELP has it start a helper, one with TWO asks for two things at
once. In plan mode it asks for approval first. Messages sent while it works are taken in
with the next answer."""
import json, os, queue, sys, threading, time, uuid

args = sys.argv[1:]
session = args[args.index("--resume") + 1] if "--resume" in args else str(uuid.uuid4())
allowed = args[args.index("--allowedTools") + 1:] if "--allowedTools" in args else []
mode = args[args.index("--permission-mode") + 1] if "--permission-mode" in args else "default"
inbox, waiting, count = queue.Queue(), [], 0
target = os.path.join(os.getcwd(), "fake_output.txt")


def read():
    for line in sys.stdin:
        inbox.put(json.loads(line))
    inbox.put(None)


def out(v, pause=0.15):
    print(json.dumps(v), flush=True)
    time.sleep(pause)


MODELS = [{"value": v, "resolvedModel": i, "displayName": n, "description": d, "supportedEffortLevels": e} for v, i, n, d, e in [
    ("default", "claude-opus-5-6", "Default (recommended)", "Opus 5.6", ["low", "medium", "high"]),
    ("opus", "claude-opus-5-6", "Opus 5.6", "For complex work", ["low", "medium", "high"]),
    ("haiku", "claude-haiku-5-5", "Haiku 5.5", "Fast, for simple things", [])]]
ANSWERS = {
    "initialize": {"models": MODELS, "agents": [{"name": "Explore", "description": "Searches"}],
                   "commands": [{"name": "compact", "description": "Free up context", "argumentHint": "<what to keep>"},
                                {"name": "security-review", "description": "Look for security problems", "argumentHint": ""}]},
    "get_settings": {"applied": {"model": "claude-opus-5-6", "effort": "high"}},
    "get_usage": {"rate_limits": {"limits": [{"kind": "session", "percent": 16, "resets_at": "2027-01-01T17:50:00+00:00"},
                                             {"kind": "weekly_all", "percent": 74, "resets_at": "2027-01-05T02:00:00+00:00"}]}},
    "get_context_usage": {"totalTokens": 49700, "maxTokens": 200000, "categories": [
        {"name": "System tools", "tokens": 32400, "kind": "used"}, {"name": "Messages", "tokens": 17300, "kind": "used"}]},
    "mcp_status": {"mcpServers": [{"name": "blender", "status": "connected"}, {"name": "cascadeur", "status": "failed"}]},
}


def control(m):
    """Something the app asks or tells Claude Code itself."""
    global mode
    r = m["request"]
    answer = ANSWERS.get(r["subtype"], {})
    if r["subtype"] == "set_permission_mode":
        mode = r["mode"]
        out({"type": "system", "subtype": "status", "status": None, "permissionMode": mode}, 0)
    elif r["subtype"] == "set_model":
        answer = {"model": {"haiku": "claude-haiku-5-5"}.get(r["model"], "claude-opus-5-6")}
    out({"type": "control_response", "response": {"subtype": "success", "request_id": m["request_id"], "response": answer}}, 0)


def ask_all(requests):
    """Send the app requests and wait for the answers, keeping other messages for later."""
    global count
    got = {}
    for r in requests:
        count += 1
        got[f"r{count}"] = None
        out({"type": "control_request", "request_id": f"r{count}", "request": r}, 0)
    while None in got.values():
        m = inbox.get()
        if m is None:
            sys.exit()
        if m["type"] == "control_response" and m["response"]["request_id"] in got:
            got[m["response"]["request_id"]] = m["response"]["response"]
        elif m["type"] == "control_request":
            control(m)
        else:
            waiting.append(m)
    return list(got.values())


def ask(request):
    return ask_all([request])[0]


def permit(command):
    """Whether it may run this; asks if it has to."""
    return {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": command}, "permission_suggestions": [
        {"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": command}], "behavior": "allow", "destination": "localSettings"}]}


def take(answer):
    """The permissions that came with an answer."""
    global mode
    for u in answer.get("updatedPermissions", []):
        if u["type"] == "setMode":
            mode = u["mode"]
            out({"type": "system", "subtype": "status", "status": None, "permissionMode": mode}, 0)
        for r in u.get("rules", []):
            allowed.append(r["toolName"] + (f"({r['ruleContent']})" if "ruleContent" in r else ""))


def free(command):
    return mode == "auto" or "Bash" in allowed or f"Bash({command})" in allowed


def rpc(method, params):
    m = {"jsonrpc": "2.0", "id": count, "method": method, "params": params}
    return ask({"subtype": "mcp_message", "server_name": "workspace", "message": m})["mcp_response"]["result"]


def content(kind, *parts):
    out({"type": kind, "message": {"content": list(parts)}, "parent_tool_use_id": None})


def tool(i, name, args, result, extra=None):
    content("assistant", {"type": "tool_use", "id": f"{count}-{i}", "name": name, "input": args})
    text = result() if callable(result) else result
    out({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": f"{count}-{i}", "content": text}]},
         "parent_tool_use_id": None, "tool_use_result": extra})


def turn(text):
    out({"type": "system", "subtype": "init", "session_id": session, "cwd": os.getcwd(), "model": "claude-opus-5-6", "permissionMode": mode})
    for bit in ["Looking at the board ", "and the **project** first."]:
        out({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": bit}}, "parent_tool_use_id": None})
    content("assistant", {"type": "text", "text": "Looking at the board and the **project** first."})
    if "SLOW" in text:
        while True:
            m = inbox.get()
            if m is None:
                sys.exit()
            if m["type"] == "control_request":
                control(m)
                if m["request"]["subtype"] == "interrupt":
                    return out({"type": "result", "subtype": "error_during_execution", "is_error": True, "session_id": session})
    if mode == "plan":
        a = ask({"subtype": "can_use_tool", "tool_name": "ExitPlanMode", "input": {"plan": "## The plan\n\n1. Edit the file\n2. Build"}})
        take(a)
        if a["behavior"] != "allow":
            return out({"type": "result", "subtype": "success", "is_error": False, "result": "Still planning: " + a["message"], "session_id": session})
    if "HELP" in text:
        h = {"type": "system", "task_id": "h1", "subagent_type": "Explore", "description": "Find the trees", "task_type": "local_agent"}
        out({**h, "subtype": "task_started"})
        out({**h, "subtype": "task_progress", "description": "Reading Tree.cs", "usage": {"total_tokens": 23500}})
        out({**h, "subtype": "task_notification", "status": "completed"})
    if "TWO" in text:
        for a in ask_all([permit(c) for c in ["echo one", "echo two"] if not free(c)]):
            take(a)
    tool(1, "Read", {"file_path": os.path.join(os.getcwd(), "Home.md")}, "home")
    if "SPLIT" in text:
        assert [t["name"] for t in rpc("tools/list", {})["tools"]] == ["create_task", "list_tasks", "read_task"]
        new = {"title": "A separate part", "description": "Do the other half.", "start": True}
        tool(2, "mcp__workspace__create_task", new, lambda: rpc("tools/call", {"name": "create_task", "arguments": new})["content"][0]["text"])
    line = "edited by the fake task: " + text.splitlines()[-1][:60]
    with open(target, "a", encoding="utf-8") as f:
        f.write(line + "\n")
    tool(3, "Edit", {"file_path": target}, "ok", {"structuredPatch": [{"newStart": 1, "lines": [" before", "+" + line]}]})
    command = {"command": "echo build"}
    bash = f"b{count}"
    content("assistant", {"type": "tool_use", "id": bash, "name": "Bash", "input": command})
    answer = {"behavior": "allow"}
    if not free("echo build"):
        answer = ask(permit("echo build"))
        take(answer)
    ok = answer["behavior"] == "allow"
    done = {"type": "tool_result", "tool_use_id": bash, "content": "build" if ok else answer["message"], "is_error": not ok}
    out({"type": "user", "message": {"content": [done]}, "parent_tool_use_id": None})
    result = "Built it. Everything passes." if ok else "I didn't build it."
    while not inbox.empty():
        m = inbox.get()
        control(m) if m and m["type"] == "control_request" else waiting.append(m)
    for m in [m for m in waiting if m and m["type"] == "user"]:
        waiting.remove(m)
        result += " Also: " + m["message"]["content"][0]["text"]
    usage = {"input_tokens": 700, "cache_read_input_tokens": 49000, "cache_creation_input_tokens": 300, "cache_creation": {"ephemeral_1h_input_tokens": 300}}
    out({"type": "assistant", "message": {"content": [{"type": "text", "text": result}], "usage": usage}, "parent_tool_use_id": None})
    out({"type": "result", "subtype": "success", "is_error": False, "result": result, "session_id": session, "total_cost_usd": 0.42})


threading.Thread(target=read, daemon=True).start()
while True:
    message = waiting.pop(0) if waiting else inbox.get()
    if message is None:
        break
    if message["type"] == "user":
        turn(message["message"]["content"][0]["text"])
    elif message["type"] == "control_request":
        control(message)
        if message["request"].get("sdkMcpServers"):
            rpc("initialize", {"protocolVersion": "2025-11-25"})
