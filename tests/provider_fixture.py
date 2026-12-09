import json
from pathlib import Path
import sys
import time

mode, state = sys.argv[1:]
state = Path(state)
system, raw = sys.stdin.read().split("\n\n## Task input\n", 1)
if mode == "fail":
    sys.exit(42)

if mode == "control":
    prompt = json.loads(raw)
    if "roles" in prompt:
        if prompt["reassignment"] is None:
            tasks = [
                {"role": "builder", "task": "Blocked draft"},
                {"role": "researcher", "task": "Finished evidence"},
            ]
        else:
            handoff = prompt["reassignment"]
            assert handoff["goal"] == "Start the crew"
            assert [task["task"] for task in handoff["unfinished"]] == ["Blocked draft"]
            assert handoff["completed"][0]["output"] == "Finished evidence done"
            assert any(agent["id"] == handoff["added_agent_id"] and agent["role"] == "reviewer"
                       for agent in prompt["agents"])
            tasks = [{"role": "builder", "task": "Reassigned draft"}]
        print(json.dumps({"tasks": tasks}))
    elif "results" in prompt:
        print("crew answer")
    else:
        if prompt["assignment"] in ["Blocked draft", "Direct long"]:
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                time.sleep(0.02)
            sys.exit(43)
        print(prompt["assignment"] + " done")
    sys.exit(0)

if mode == "crew":
    prompt = json.loads(raw)
    first = prompt["goal"] == "First request"
    if "roles" in prompt:
        if first:
            assert prompt["agents"] == []
            tasks = [{"role": "builder", "task": "Build first draft"}]
        else:
            assert prompt["history"][0]["answer"] == "first answer"
            agent_ids = {agent["role"]: agent["id"] for agent in prompt["agents"]}
            tasks = [
                {"agent_id": agent_ids["builder"], "task": "Extend draft"},
                {"agent_id": agent_ids["reviewer"], "task": "Review draft"},
                {"role": "researcher", "task": "Find evidence"},
            ]
        print(json.dumps({"tasks": tasks}))
    elif "results" in prompt:
        if not first:
            assert prompt["history"][0]["goal"] == "First request"
            assert len(prompt["results"]) == 3
        print("first answer" if first else "second answer")
    else:
        if prompt["assignment"] == "Extend draft":
            assert prompt["history"][0]["output"] == "first draft"
        else:
            assert prompt["history"] == []
        print("first draft" if first else prompt["assignment"] + " done")
    sys.exit(0)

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
