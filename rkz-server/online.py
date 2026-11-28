# -*- coding: utf-8 -*-
"""Какие машины сервер hbbs считает подключёнными. Только спрашивает, ничего не меняет.

Тот же вопрос задаёт программа, когда рисует зелёные точки в списке. Запускать на сервере:
  sudo python3 online.py            число машин в сети и их ID одной строкой
"""
import socket
import sqlite3


def varint(n):
    out = b''
    while True:
        b = n & 0x7F
        n >>= 7
        out += bytes([b | (0x80 if n else 0)])
        if not n:
            return out


ids = [r[0] for r in sqlite3.connect('/var/lib/rustdesk-api/data/rustdeskapi.db').execute(
    "SELECT id FROM peers WHERE id != '' ORDER BY id")]
body = b''.join(varint(2 << 3 | 2) + varint(len(i)) + i.encode() for i in ids)
msg = varint(23 << 3 | 2) + varint(len(body)) + body          # OnlineRequest
n = len(msg)
head = bytes([n << 2]) if n <= 0x3F else (n << 2 | 1).to_bytes(2, 'little') if n <= 0x3FFF \
    else (n << 2 | 2).to_bytes(3, 'little')
s = socket.create_connection(('127.0.0.1', 21115), timeout=5)
s.sendall(head + msg)
data = b''
while True:
    part = s.recv(4096)
    if not part:
        break
    data += part
    hl = (data[0] & 3) + 1
    if len(data) >= hl and len(data) >= hl + (int.from_bytes(data[:hl], 'little') >> 2):
        break
hl = (data[0] & 3) + 1
frame = data[hl:]
# RendezvousMessage{online_response=24{states=1}}: метка сообщения (два байта), длина, метка поля, длина, биты
i = 2
while frame[i] & 0x80:
    i += 1
i += 1
states = b''
if i < len(frame):
    i += 1
    ln, shift = 0, 0
    while True:
        b = frame[i]; i += 1
        ln |= (b & 0x7F) << shift; shift += 7
        if not b & 0x80:
            break
    states = frame[i:i + ln]
on = [pid for k, pid in enumerate(ids) if k // 8 < len(states) and states[k // 8] & (1 << (7 - k % 8))]
print(len(on), 'из', len(ids), 'в сети:', ' '.join(on))
