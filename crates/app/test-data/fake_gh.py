"""Stands in for the GitHub CLI in tests: `gh issue list|create|edit|close|reopen`,
keeping the issues in the JSON file named by FAKE_GH_DB."""
import json, os, sys

args = sys.argv[1:]
assert args[0] == "issue" and args[args.index("--repo") + 1] == "a/b", args
db = os.environ["FAKE_GH_DB"]
with open(db, encoding="utf-8") as f:
    issues = json.load(f)
cmd = args[1]
title = next((a[len("--title="):] for a in args if a.startswith("--title=")), None)
body = sys.stdin.buffer.read().decode("utf-8") if "--body-file=-" in args else None

if cmd == "list":
    sys.stdout.buffer.write(json.dumps(issues).encode("utf-8"))
elif cmd == "create":
    number = max(i["number"] for i in issues) + 1
    issues.append({"number": number, "title": title, "body": body, "state": "OPEN"})
    print(f"https://github.com/a/b/issues/{number}")
else:
    it = next(i for i in issues if i["number"] == int(args[2]))
    if cmd == "edit":
        it["title"], it["body"] = title, body
    elif cmd == "close":
        it["state"] = "CLOSED"
    elif cmd == "reopen":
        it["state"] = "OPEN"
with open(db, "w", encoding="utf-8") as f:
    json.dump(issues, f)
