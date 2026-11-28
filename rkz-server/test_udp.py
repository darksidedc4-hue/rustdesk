# -*- coding: utf-8 -*-
"""Проверка сервера hbbs с нашей правкой: UDP, WebRTC и прежний порядок.

Скрипт изображает две машины. «Б» регистрируется на сервере, как это делает установленная программа, «А»
просит подключение к ней. Проверяется то, что видит каждая сторона. Сервер запускается отдельно, на своих
портах и в своей папке, боевой сервер не затрагивается:

  mkdir /tmp/hbbs-test && cd /tmp/hbbs-test && <hbbs> -k _ --mask 127.0.0.0/8 -p 31116 -a 31114 &
  python3 test_udp.py /tmp/hbbs-test 31116

Сообщения собираются вручную по rendezvous.proto: полей мало, сторонние библиотеки не нужны.
"""
import os
import socket
import sys
import time

DIR, PORT = sys.argv[1], int(sys.argv[2])
HOST = '127.0.0.1'
KEY = open(os.path.join(DIR, 'id_ed25519.pub')).read().strip()
OK, BAD = [], []


def check(name, cond, got=None):
    (OK if cond else BAD).append(name)
    print(('  да   ' if cond else '  НЕТ  ') + name + ('' if cond else '   получено: %r' % (got,)))


# ---------------------------------------------------------------- protobuf вручную
def varint(n):
    out = b''
    while True:
        b = n & 0x7F
        n >>= 7
        out += bytes([b | (0x80 if n else 0)])
        if not n:
            return out


def enc(fields):
    """fields: [(номер, значение)], значение int (varint) или bytes/str (длина + содержимое)."""
    out = b''
    for num, val in fields:
        if isinstance(val, bool):
            val = int(val)
        if isinstance(val, int):
            if val:
                out += varint(num << 3) + varint(val)
        else:
            if isinstance(val, str):
                val = val.encode()
            if val:
                out += varint(num << 3 | 2) + varint(len(val)) + val
    return out


def dec(data):
    """Возвращает {номер: значение}: int для varint, bytes для вложенного."""
    res, i = {}, 0
    while i < len(data):
        key, shift = 0, 0
        while True:
            b = data[i]; i += 1
            key |= (b & 0x7F) << shift; shift += 7
            if not b & 0x80:
                break
        num, wt = key >> 3, key & 7
        if wt == 0:
            val, shift = 0, 0
            while True:
                b = data[i]; i += 1
                val |= (b & 0x7F) << shift; shift += 7
                if not b & 0x80:
                    break
        elif wt == 2:
            n, shift = 0, 0
            while True:
                b = data[i]; i += 1
                n |= (b & 0x7F) << shift; shift += 7
                if not b & 0x80:
                    break
            val = data[i:i + n]; i += n
        else:
            raise ValueError('wire type %d' % wt)
        res[num] = val
    return res


# номера сообщений в RendezvousMessage
REGISTER_PEER, REGISTER_PEER_RESP, PH_REQUEST, PUNCH_HOLE, PH_SENT, PH_RESPONSE = 6, 7, 8, 9, 10, 11
FETCH_LOCAL, LOCAL_ADDR, REGISTER_PK, REGISTER_PK_RESP, TEST_NAT, TEST_NAT_RESP, KEY_EXCHANGE, ICE = \
    12, 13, 15, 16, 20, 21, 25, 29


def msg(kind, fields):
    body = enc(fields)
    return varint(kind << 3 | 2) + varint(len(body)) + body


def unmsg(data):
    top = dec(data)
    kind = next(iter(top))
    return kind, dec(top[kind])


def addr_decode(b):
    v = int.from_bytes(b + bytes(16 - len(b)), 'little')
    tm = (v >> 17) & 0xFFFFFFFF
    ip = ((v >> 49) - tm) & 0xFFFFFFFF
    port = ((v & 0xFFFFFF) - (tm & 0xFFFF)) & 0xFFFF    # сервер тоже оставляет от разности 16 бит
    return '.'.join(str(x) for x in ip.to_bytes(4, 'little')), port


# ---------------------------------------------------------------- транспорт
def udp():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind((HOST, 0))
    s.settimeout(2)
    return s


def udp_get(s, want, tries=6):
    for _ in range(tries):
        try:
            data, _a = s.recvfrom(4096)
        except socket.timeout:
            return None, {}
        kind, body = unmsg(data)
        if kind == want:
            return kind, body
    return None, {}


class Tcp:
    def __init__(self):
        self.s = socket.create_connection((HOST, PORT), timeout=3)
        self.addr = self.s.getsockname()

    def send(self, data):
        n = len(data)
        if n <= 0x3F:
            head = bytes([n << 2])
        elif n <= 0x3FFF:
            head = (n << 2 | 1).to_bytes(2, 'little')
        elif n <= 0x3FFFFF:
            head = (n << 2 | 2).to_bytes(3, 'little')
        else:
            head = (n << 2 | 3).to_bytes(4, 'little')
        self.s.sendall(head + data)

    def _read(self, n):
        out = b''
        while len(out) < n:
            part = self.s.recv(n - len(out))
            if not part:
                raise EOFError
            out += part
        return out

    def get(self, want, timeout=3):
        """Следующее сообщение нужного вида; обмен ключами в начале соединения пропускается."""
        self.s.settimeout(timeout)
        try:
            while True:
                head = self._read(1)
                head += self._read(head[0] & 3)
                data = self._read(int.from_bytes(head, 'little') >> 2)
                kind, body = unmsg(data)
                if kind == want:
                    return kind, body
        except (socket.timeout, EOFError, OSError):
            return None, {}

    def closed(self, timeout=2):
        self.s.settimeout(timeout)
        try:
            return self.s.recv(1) == b''
        except socket.timeout:
            return False
        except OSError:
            return True


# ---------------------------------------------------------------- машина Б
ID_B = '9%08d' % (int(time.time()) % 100000000)
b = udp()
b.sendto(msg(REGISTER_PEER, [(1, ID_B)]), (HOST, PORT))
_k, r = udp_get(b, REGISTER_PEER_RESP)
b.sendto(msg(REGISTER_PK, [(1, ID_B), (2, os.urandom(16)), (3, os.urandom(32))]), (HOST, PORT))
kind, r = udp_get(b, REGISTER_PK_RESP)
check('машина Б зарегистрировалась', kind == REGISTER_PK_RESP and r.get(1, 0) == 0, r)
b.sendto(msg(REGISTER_PEER, [(1, ID_B)]), (HOST, PORT))
udp_get(b, REGISTER_PEER_RESP)

print('1. Сервер называет UDP-порт')
a_udp = udp()
a_udp.sendto(msg(TEST_NAT, []), (HOST, PORT))
kind, r = udp_get(a_udp, TEST_NAT_RESP)
check('на проверку по UDP пришёл ответ', kind == TEST_NAT_RESP, kind)
check('в ответе порт, с которого спрашивали', r.get(1) == a_udp.getsockname()[1], r)

print('2. Обычный запрос (без UDP и WebRTC) идёт прежним порядком')
a = Tcp()
a.send(msg(PH_REQUEST, [(1, ID_B), (3, KEY), (6, '1.4.9')]))
kind, r = udp_get(b, FETCH_LOCAL)
check('Б получила запрос локального адреса, как раньше', kind == FETCH_LOCAL, kind)
t = Tcp()
t.send(msg(LOCAL_ADDR, [(1, r.get(1, b'')), (2, b'\x01\x02\x03\x04\x05\x06'), (4, ID_B), (5, '1.4.9')]))
kind, r = a.get(PH_RESPONSE)
check('А получила локальный адрес Б', kind == PH_RESPONSE and r.get(6) == 1 and r.get(2), r)
check('без пометки UDP', not r.get(9), r)

print('3. Запрос с UDP-портом')
a = Tcp()
a.send(msg(PH_REQUEST, [(1, ID_B), (3, KEY), (6, '1.5.3'), (7, 45678)]))
kind, ph = udp_get(b, PUNCH_HOLE)
check('Б получила запрос на пробивку (а не локальный адрес)', kind == PUNCH_HOLE, kind)
check('в нём UDP-порт А', ph.get(4) == 45678, ph)
check('в нём адрес А', addr_decode(ph.get(1, b'')) == a.addr, (addr_decode(ph.get(1, b'')), a.addr))
b2 = udp()
sent = msg(PH_SENT, [(1, ph.get(1, b'')), (2, ID_B), (5, '1.5.3')])
for _ in range(3):    # программа шлёт ответ трижды
    b2.sendto(sent, (HOST, PORT))
kind, r = a.get(PH_RESPONSE)
check('А получила ответ по своему соединению', kind == PH_RESPONSE, kind)
check('ответ помечен как UDP', r.get(9) == 1, r)
check('в ответе UDP-адрес Б, с которого она ответила', addr_decode(r.get(1, b'')) == b2.getsockname(),
      (addr_decode(r.get(1, b'')), b2.getsockname()))
check('есть подписанный ключ Б', bool(r.get(2)), r)

print('4. Запрос с предложением WebRTC')
a = Tcp()
a.send(msg(PH_REQUEST, [(1, ID_B), (3, KEY), (6, '1.5.3'), (12, 'webrtc://offer')]))
kind, ph = udp_get(b, PUNCH_HOLE)
check('Б получила запрос на пробивку', kind == PUNCH_HOLE, kind)
check('в нём предложение WebRTC', ph.get(10) == b'webrtc://offer', ph)
t = Tcp()
t.send(msg(PH_SENT, [(1, ph.get(1, b'')), (2, ID_B), (5, '1.5.3'), (8, 'webrtc://answer')]))
kind, r = a.get(PH_RESPONSE)
check('А получила ответ WebRTC', kind == PH_RESPONSE and r.get(12) == b'webrtc://answer', r)
check('без пометки UDP (ответ пришёл по TCP)', not r.get(9), r)
ice = Tcp()
for c in (b'cand-b-1', b'cand-b-2'):
    ice.send(msg(ICE, [(2, ph.get(1, b'')), (3, 'sess'), (4, c)]))
kind, r1 = a.get(ICE)
kind2, r2 = a.get(ICE)
check('кандидаты Б дошли до А по тому же соединению', (r1.get(4), r2.get(4)) == (b'cand-b-1', b'cand-b-2'),
      (r1, r2))
check('ключ сеанса сохранён', r1.get(3) == b'sess', r1)
check('соединение Б для кандидатов сервер не закрывает', not ice.closed(1))
a.send(msg(ICE, [(1, ID_B), (3, 'sess'), (4, 'cand-a-1')]))
kind, r = udp_get(b, ICE)
check('кандидат А дошёл до Б', kind == ICE and r.get(4) == b'cand-a-1' and r.get(3) == b'sess', r)

print('5. Запрос с UDP и WebRTC вместе (режим «Авто»)')
a = Tcp()
a.send(msg(PH_REQUEST, [(1, ID_B), (3, KEY), (6, '1.5.3'), (7, 45679), (12, 'webrtc://offer2')]))
kind, ph = udp_get(b, PUNCH_HOLE)
check('Б получила и порт, и предложение', ph.get(4) == 45679 and ph.get(10) == b'webrtc://offer2', ph)
b3 = udp()
b3.sendto(msg(PH_SENT, [(1, ph.get(1, b'')), (2, ID_B), (5, '1.5.3'), (8, 'webrtc://answer2')]), (HOST, PORT))
kind, r = a.get(PH_RESPONSE)
check('А получила ответ: UDP-адрес и ответ WebRTC', r.get(9) == 1 and r.get(12) == b'webrtc://answer2', r)
ice = Tcp()
ice.send(msg(ICE, [(2, ph.get(1, b'')), (3, 'sess2'), (4, 'cand-b-3')]))
kind, r = a.get(ICE)
check('после такого ответа кандидаты Б тоже доходят', r.get(4) == b'cand-b-3', r)

print('6. Запрос с требованием идти через сервер')
a = Tcp()
a.send(msg(PH_REQUEST, [(1, ID_B), (2, 2), (3, KEY), (6, '1.5.3'), (8, True), (7, 45680)]))
kind, ph = udp_get(b, PUNCH_HOLE)
check('требование дошло до Б', kind == PUNCH_HOLE and ph.get(5) == 1, ph)

print('7. Защита')
x = Tcp()
x.send(msg(ICE, [(1, ID_B), (3, 'sess'), (4, 'cand-x')]))
kind, r = udp_get(b, ICE, tries=2)
check('кандидат от соединения, не делавшего запрос, до Б не доходит', kind is None, r)
a = Tcp()
a.send(msg(PH_REQUEST, [(1, ID_B), (3, 'wrong-key'), (6, '1.5.3'), (7, 45681)]))
kind, r = a.get(PH_RESPONSE)
check('запрос с неверным ключом сервера отклонён', kind == PH_RESPONSE and r.get(3) == 3, r)
a = Tcp()
a.send(msg(PH_REQUEST, [(1, '123456789'), (3, KEY), (6, '1.5.3'), (7, 45682)]))
kind, r = a.get(PH_RESPONSE)
check('запрос к несуществующей машине: «нет такой»', kind == PH_RESPONSE and not r.get(1), r)

print()
print('ИТОГ: прошло %d, не прошло %d' % (len(OK), len(BAD)))
for name in BAD:
    print('  не прошло:', name)
sys.exit(1 if BAD else 0)
