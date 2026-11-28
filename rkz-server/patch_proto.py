# -*- coding: utf-8 -*-
"""Протокол сервера: поля, которыми новые клиенты договариваются о UDP, IPv6 и WebRTC.

Номера и типы полей взяты из rendezvous.proto клиента 1.5.3. Поле request_region в этой версии сервера нигде
не используется, а его номера в новом протоколе заняты другими полями, поэтому оно убрано.
  python patch_proto.py <путь к rendezvous.proto>
"""
import sys

path = sys.argv[1]
text = open(path, 'rb').read().decode('utf-8')
assert '\r' not in text


def once(old, new):
    global text
    assert text.count(old) == 1, (old[:60], text.count(old))
    text = text.replace(old, new)


once('''  ConnType conn_type = 4;
  string token = 5;
}
''', '''  ConnType conn_type = 4;
  string token = 5;
  string version = 6;
  int32 udp_port = 7;
  bool force_relay = 8;
  int32 upnp_port = 9;
  bytes socket_addr_v6 = 10;
  string switch_code = 11;
  string webrtc_sdp_offer = 12;
}
''')
once('''  NatType nat_type = 3;
  string request_region = 4;
}
''', '''  NatType nat_type = 3;
  int32 udp_port = 4;
  bool force_relay = 5;
  int32 upnp_port = 6;
  bytes socket_addr_v6 = 7;
  string webrtc_sdp_offer = 10;
}
''')
once('''  string version = 5;
  string request_region = 6;
}

message RegisterPk''', '''  string version = 5;
  int32 upnp_port = 6;
  bytes socket_addr_v6 = 7;
  string webrtc_sdp_answer = 8;
}

message RegisterPk''')
once('''  string other_failure = 7;
}
''', '''  string other_failure = 7;
  int32 feedback = 8;
  bool is_udp = 9;
  int32 upnp_port = 10;
  bytes socket_addr_v6 = 11;
  string webrtc_sdp_answer = 12;
}
''')
once('''  string token = 8;
  string request_region = 9;
}
''', '''  string token = 8;
}
''')
once('''  string version = 7;
  string request_region = 8;
}
''', '''  string version = 7;
  int32 feedback = 9;
  bytes socket_addr_v6 = 10;
  int32 upnp_port = 11;
  string webrtc_sdp_answer = 12;
}
''')
once('''  string relay_server = 2;
  string request_region = 3;
}
''', '''  string relay_server = 2;
  bytes socket_addr_v6 = 3;
}
''')
once('''  string version = 5;
  string request_region = 6;
}

message PeerDiscovery''', '''  string version = 5;
  bytes socket_addr_v6 = 6;
}

message PeerDiscovery''')
once('''message RendezvousMessage {
''', '''message IceCandidate {
  string id = 1;
  bytes socket_addr = 2;
  string session_key = 3;
  string candidate = 4;
}

message RendezvousMessage {
''')
once('''    KeyExchange key_exchange = 25;
''', '''    KeyExchange key_exchange = 25;
    IceCandidate ice_candidate = 29;
''')
assert 'request_region' not in text
open(path, 'wb').write(text.encode('utf-8'))
print('ok', path)
