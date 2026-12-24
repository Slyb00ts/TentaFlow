"""The way between TentaFlow and the network of the "Tabele i zapytania" containers.

That network has no way out and the host opens no port for it. This program
lives inside it and does two things for TentaFlow, asked over a unix socket only
TentaFlow's user can reach:

    listen <port>       opens a listening socket here and hands it over
    dial <name> <port>  connects to another container and hands the connection over

It keeps no copy of what it hands over. When TentaFlow stops, its sockets close
with it and the containers are refused at once instead of waiting for an answer.
A `listen` conversation stays open: its end tells TentaFlow that this program,
and with it the network of the socket, is gone.
"""

import os
import socket
import threading

PATH = "/run/tentaflow/door.sock"


def opened(words):
    if words[0] == "listen":
        return socket.create_server(("0.0.0.0", int(words[1])), backlog=1024)
    if words[0] == "dial":
        return socket.create_connection((words[1], int(words[2])), timeout=5)
    raise ValueError("unknown request")


def answer(talk):
    with talk:
        talk.settimeout(10)
        try:
            words = talk.recv(256).decode().split()
            with opened(words) as found:
                found.settimeout(None)
                socket.send_fds(talk, [b"+"], [found.fileno()])
        except (OSError, ValueError, IndexError) as e:
            try:
                talk.sendall(b"-" + str(e).encode())
            except OSError:
                pass
            return
        if words[0] == "listen":
            talk.settimeout(None)
            try:
                talk.recv(1)
            except OSError:
                pass


def main():
    if os.path.exists(PATH):
        os.unlink(PATH)
    os.umask(0o177)
    door = socket.socket(socket.AF_UNIX)
    door.bind(PATH)
    door.listen(64)
    while True:
        talk, _ = door.accept()
        threading.Thread(target=answer, args=(talk,), daemon=True).start()


main()
