// rkz: what the program asks the company panel under the account it is logged in with:
// a one-time pass instead of the shared password, who is connected to which computer,
// and quick actions on the computer of the open session.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:bot_toast/bot_toast.dart';
import 'package:get/get.dart';

import 'common.dart';
import 'models/platform_model.dart';

/// Computer ID -> who is connected to it now. Filled while the list of computers is on screen.
final rkzBusy = <String, String>{}.obs;

/// A request to the panel. Null when not logged in, on any failure or refusal.
Future<dynamic> rkzPanel(String path, {Map<String, dynamic>? body}) async {
  final token = bind.mainGetLocalOption(key: 'access_token');
  if (token.isEmpty) return null;
  HttpClient? client;
  try {
    client = HttpClient()..connectionTimeout = const Duration(seconds: 2);
    final uri = Uri.parse('$kRkzPanelUrl$path');
    final req =
        body == null ? await client.getUrl(uri) : await client.postUrl(uri);
    req.headers.set('Authorization', 'Bearer $token');
    if (body != null) {
      req.headers.contentType = ContentType.json;
      req.add(utf8.encode(jsonEncode(body)));
    }
    final resp = await req.close().timeout(const Duration(seconds: 3));
    final text = await resp.transform(utf8.decoder).join();
    if (resp.statusCode != 200) return null;
    return jsonDecode(text);
  } catch (_) {
    return null;
  } finally {
    client?.close(force: true);
  }
}

/// A one-time pass for this computer, or null: then the usual password is asked.
/// The panel gives a pass only for computers of the enterprise this account manages.
Future<String?> rkzPass(String id) async {
  final got = await rkzPanel('api/client/pass',
      body: {'peer': id.replaceAll(' ', '')});
  final pass = got is Map ? '${got['pass'] ?? ''}' : '';
  return pass.isEmpty ? null : pass;
}

Future<void> rkzRefreshBusy() async {
  final got = await rkzPanel('api/client/busy');
  if (got is Map) {
    rkzBusy.assignAll(got.map((k, v) => MapEntry('$k', '$v')));
  }
}

/// Runs a quick action on the computer of the open session and tells how it went. The service
/// there takes it from the panel within a few seconds.
Future<void> rkzQuickAction(String id, String kind, String title) async {
  final got = await rkzPanel('api/client/action',
      body: {'peer': id.replaceAll(' ', ''), 'kind': kind});
  if (got is! Map || got['ok'] != true) {
    showToast('$title: панель не приняла действие');
    return;
  }
  showToast('$title: отправлено');
  for (var i = 0; i < 20; i++) {
    await Future.delayed(const Duration(seconds: 3));
    final st = await rkzPanel('api/client/action/state', body: {'id': got['id']});
    if (st is! Map) continue;
    if (st['state'] == 'done') {
      showToast('$title: ${st['result']}');
      return;
    }
    if (st['state'] == 'fail') {
      showToast('$title: не получилось, ${st['result']}');
      return;
    }
  }
  showToast('$title: компьютер не ответил за минуту');
}

// ---------------------------------------------------------------- способ подключения

/// Настройка «Подключение»: какой способ пробует программа, когда подключается сама.
const String kRkzTransportOption = 'rkz-transport';

/// Способы в том порядке, в каком их показывают настройки.
const Map<String, String> rkzTransports = {
  'auto': 'Авто: все способы сразу, берётся первый удачный',
  'tcp': 'Напрямую, TCP',
  'udp': 'Напрямую, UDP',
  'webrtc': 'WebRTC',
  'ipv6': 'IPv6',
  'relay': 'Через сервер',
};

/// Способ, которым идёт сеанс, словами для вкладки.
String rkzTransportName(String streamType, bool direct) {
  if (streamType == 'Relay' || streamType == 'WebSocket') return 'через сервер';
  if (streamType.isEmpty) return direct ? 'напрямую' : 'через сервер';
  return direct ? 'напрямую, $streamType' : '$streamType, через сервер';
}

/// Машины, к которым выбранным в настройках способом подключиться не получилось: ID и название способа.
final rkzTransportMiss = <String, String>{}.obs;

/// Приписка к способу на вкладке сеанса, пока сеанс идёт не тем способом, который выбран.
String rkzTransportMissNote(String peerId) {
  final name = rkzTransportMiss[peerId];
  return name == null ? '' : ' (способ «$name» не сработал)';
}

/// Итог подключения: [chosen] не пуст, когда выбранный в настройках способ не сработал и сеанс пошёл другим.
void rkzTransportResult(
    String peerId, String chosen, String streamType, bool direct) {
  if (chosen.isEmpty) {
    rkzTransportMiss.remove(peerId);
    return;
  }
  final name = (rkzTransports[chosen] ?? chosen).split(':').first;
  rkzTransportMiss[peerId] = name;
  BotToast.showText(
      text: 'Способом «$name» подключиться не получилось. '
          'Подключено ${rkzTransportName(streamType, direct)}.',
      duration: const Duration(seconds: 7));
}
