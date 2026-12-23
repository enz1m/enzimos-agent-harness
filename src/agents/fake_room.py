"""Stands in for the unit a server runs an agent program in."""
import json, os, select, socket, subprocess, sys

agent, path, program, bridge = sys.argv[1:]
here = os.path.dirname(program)
version = os.path.join(here, "version")
listener = socket.socket(socket.AF_UNIX)
listener.bind(path)
listener.listen()


def arguments(line):
    kind = line.pop("do")
    if agent == "agent-codex":
        return ["app-server"]
    if agent == "agent-antigravity":
        return ["usage"] if kind == "usage" else ["acp", "--gemini-dir", here + "/.gemini"]
    if kind != "chat":
        return ["auth", {"status": "status", "sign-out": "logout"}[kind]]
    assert set(line) <= {"model", "effort", "thinking", "start", "session", "from", "last"}, line
    if line["start"] == "resume":
        return ["--resume=" + line["session"]]
    if line["start"] == "fork":
        return ["--resume=" + line["from"], "--session-id=" + line["session"]]
    return ["--session-id=" + line["session"]]


while True:
    stream, _ = listener.accept()
    leaving = os.path.join(here, "leaving")
    if os.path.exists(leaving) and os.path.getsize(leaving):
        os.truncate(leaving, os.path.getsize(leaving) - 1)
        stream.close()
        continue
    raw = b""
    while not raw.endswith(b"\n"):
        raw += stream.recv(1)
    with open(os.path.join(here, "lines"), "ab") as log:
        log.write(raw)
    line = json.loads(raw)
    assert line.pop("v") == 1
    now = open(version).read() if os.path.exists(version) else "9.9.9"
    if now == "room":
        stream.sendall(b'{"v":1,"error":"room"}\n')
        stream.close()
        continue
    stream.sendall(json.dumps({"v": 1, "ready": True, "version": now, "folder": "/tmp/chat"}).encode() + b"\n")
    child = subprocess.Popen([program, *arguments(line)], stdin=stream, stdout=stream, env={
        **os.environ, "HOME": here, "GEMINI_HOME": here + "/.gemini", "BRIDGE_SOCKET": bridge})
    hangup = select.poll()
    hangup.register(stream, select.POLLRDHUP)
    while child.poll() is None and not hangup.poll(20):
        pass
    child.kill()
    child.wait()
    stream.close()
