import json
from pathlib import Path
import sys
import time

mode, state = sys.argv[1:]
state = Path(state)
system, raw = sys.stdin.read().split("\n\n## Task input\n", 1)
if mode == "fail":
    sys.exit(42)

assert "Use the field notes as evidence." in system

def wait_for(name):
    deadline = time.monotonic() + 15
    while not (state / name).is_file():
        if time.monotonic() > deadline:
            sys.exit(43)
        time.sleep(0.02)

prompt = json.loads(raw)
if mode == "controller":
    assert "Summarize disagreements in a separate paragraph." in system
    if "roles" in prompt:
        wait_for("allow-plan")
        print(json.dumps({"tasks": [
            {"role": "researcher", "task": f"Read evidence {i}"}
            for i in range(7)
        ]}))
    else:
        assert len(prompt["results"]) == 7
        assert all(result["output"] == "worker finding" for result in prompt["results"])
        print("combined answer")
else:
    assert mode == "worker"
    assert "Summarize disagreements in a separate paragraph." not in system
    assert system.startswith("Evidence Reader")
    if prompt["assignment"] == "Read evidence 0":
        wait_for("allow-first-worker")
    print("worker finding")
