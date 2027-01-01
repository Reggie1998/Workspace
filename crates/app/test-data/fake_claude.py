"""Stands in for `claude -p --output-format stream-json` in tests: logs what it was
given, edits a file in its working folder, and asks for one Bash command."""
import json, os, sys, time, uuid

args = sys.argv[1:]
msg = json.loads(sys.stdin.readline())
text = msg["message"]["content"][0]["text"]
log = os.environ.get("FAKE_CLAUDE_LOG") or os.devnull
with open(log, "a", encoding="utf-8") as f:
    f.write(json.dumps({"cwd": os.getcwd(), "args": args, "message": text}) + "\n")

def out(v):
    print(json.dumps(v), flush=True)
    time.sleep(0.7)

session = args[args.index("--resume") + 1] if "--resume" in args else str(uuid.uuid4())
allowed = args[args.index("--allowedTools") + 1:] if "--allowedTools" in args else []
out({"type": "system", "subtype": "init", "session_id": session, "cwd": os.getcwd()})
target = os.path.join(os.getcwd(), "fake_output.txt")
out({"type": "assistant", "message": {"content": [{"type": "text", "text": "Looking at the board and the project first."}]}})
out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "1", "name": "Read", "input": {"file_path": os.path.join(os.getcwd(), "Home.md")}}]}})
out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "2", "name": "Grep", "input": {"pattern": "Bear Trap"}}]}})
with open(target, "a", encoding="utf-8") as f:
    f.write("edited by the fake task: " + text.splitlines()[-1][:60] + "\n")
out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "3", "name": "Edit", "input": {"file_path": target}}]}})
denials = []
if "Bash(echo build)" in allowed:
    out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "4", "name": "Bash", "input": {"command": "echo build"}}]}})
    result = "Built it. Everything passes."
elif "--resume" not in args:
    out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "4", "name": "Bash", "input": {"command": "echo build"}}]}})
    denials = [{"tool_name": "Bash", "tool_use_id": "4", "tool_input": {"command": "echo build"}}]
    result = "I changed fake_output.txt. I wanted to run the build to check it, but I'm not allowed to run commands yet."
else:
    result = "Done: " + text.splitlines()[-1][:80]
out({"type": "result", "subtype": "success", "is_error": False, "result": result, "session_id": session,
     "duration_ms": 4000, "permission_denials": denials})
