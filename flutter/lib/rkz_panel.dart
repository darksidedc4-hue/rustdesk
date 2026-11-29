// rkz: what the program asks the company panel: the one-time pass that opens a computer (there
// are no passwords to type), who is connected to which computer, and quick actions on the
// computer of the open session.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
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
  return _rkzRequest(path, body: body, token: token);
}

Future<dynamic> _rkzRequest(String path,
    {Map<String, dynamic>? body, String token = ''}) async {
  HttpClient? client;
  try {
    client = HttpClient()..connectionTimeout = const Duration(seconds: 2);
    final uri = Uri.parse('$kRkzPanelUrl$path');
    final req =
        body == null ? await client.getUrl(uri) : await client.postUrl(uri);
    if (token.isNotEmpty) req.headers.set('Authorization', 'Bearer $token');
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

/// What opens computer [id], and why nothing does when the first is empty. Computers are entered
/// only through the panel: under an administrator's account (computers of its enterprise), or
/// from a computer the panel gave the right to enter (all computers). The panel answers with a
/// one-time pass, or, for a computer on an old build that knows no passes, with its password.
/// [manual]: an old build whose password the panel does not know; it may be typed by hand.
Future<({String pass, String why, bool manual})> rkzSecret(String id) async {
  final peer = id.replaceAll(' ', '');
  var why = 'Войдите в учётную запись: подключаться можно только под учёткой '
      'администратора или с компьютера, которому в панели дано право входа.';
  if (bind.mainGetLocalOption(key: 'access_token').isNotEmpty) {
    // this computer is named too: the person at the other one sees its name from the panel
    final got = await rkzPanel('api/client/pass', body: {
      'peer': peer,
      'me': {'id': await bind.mainGetMyId(), 'uuid': await bind.mainGetUuid()},
    });
    final pass = got is Map ? '${got['pass'] ?? ''}' : '';
    if (pass.isNotEmpty) return (pass: pass, why: '', manual: false);
    if (got is Map && '${got['why'] ?? ''}'.isNotEmpty) why = '${got['why']}';
    // asked as this computer the answer would be the same
    if (got is Map && got['manual'] == true) {
      return (pass: '', why: why, manual: true);
    }
  }
  // without an account, or when the account may not: as this computer
  final got = await _rkzRequest('api/machine/pass', body: {
    'peer': peer,
    'id': await bind.mainGetMyId(),
    'uuid': await bind.mainGetUuid(),
  });
  final pass = got is Map ? '${got['pass'] ?? ''}' : '';
  if (pass.isNotEmpty) return (pass: pass, why: '', manual: false);
  if (got is Map && got['manual'] == true) {
    return (pass: '', why: '${got['why'] ?? why}', manual: true);
  }
  if (got == null) why = 'Панель не отвечает, пропуск взять негде.';
  return (pass: '', why: why, manual: false);
}

/// A one-time pass for this computer, or null. Asked before a session starts, so that it starts
/// already logged in.
Future<String?> rkzPass(String id) async {
  final got = await rkzSecret(id);
  return got.pass.isEmpty ? null : got.pass;
}

final _rkzAsked = <String, DateTime>{};

/// Sessions where a password was just typed by hand.
final _rkzTyped = <String>{};

/// The computer of a session asks for a password. Nobody types one: the panel gives a pass to
/// whoever may enter. A second request right after the first means the pass was refused; then
/// the person is told there is no access, and no password field is offered. The exception is a
/// computer on an old build whose password the panel does not know (the owner, 29.11): its
/// password may be typed by hand.
Future<void> rkzLoginByPanel(
    SessionID sessionId, String peerId, OverlayDialogManager dm) async {
  final key = sessionId.toString();
  // the computer asks again after a typed password: it did not fit
  if (_rkzTyped.remove(key)) {
    _rkzAsked.remove(key);
    _rkzPasswordDialog(sessionId, dm, 'Пароль не подошёл. Попробуйте ещё раз.');
    return;
  }
  final last = _rkzAsked[key];
  final again = last != null &&
      DateTime.now().difference(last) < const Duration(seconds: 30);
  _rkzAsked[key] = DateTime.now();
  var why = 'Компьютер не принял пропуск из панели.';
  if (!again) {
    dm.dismissAll();
    dm.showLoading('Беру пропуск из панели…', onCancel: closeConnection);
    final got = await rkzSecret(peerId);
    dm.dismissAll();
    if (got.pass.isNotEmpty) {
      bind.sessionLogin(
          sessionId: sessionId,
          osUsername: '',
          osPassword: '',
          password: got.pass,
          remember: false);
      return;
    }
    why = got.why;
    if (got.manual) {
      _rkzAsked.remove(key);
      _rkzPasswordDialog(sessionId, dm, why);
      return;
    }
  }
  _rkzAsked.remove(key);
  dm.dismissAll();
  dm.show((setState, close, context) => CustomAlertDialog(
        title: const Text('Нет доступа'),
        content: Text(why),
        actions: [
          dialogButton('Закрыть', onPressed: () {
            close();
            closeConnection();
          }),
        ],
      ));
}

/// The text of why the panel cannot open the computer, and a field for its password.
void _rkzPasswordDialog(
    SessionID sessionId, OverlayDialogManager dm, String text) {
  final controller = TextEditingController();
  dm.dismissAll();
  dm.show((setState, close, context) {
    submit() {
      final password = controller.text;
      if (password.isEmpty) return;
      _rkzTyped.add(sessionId.toString());
      close();
      bind.sessionLogin(
          sessionId: sessionId,
          osUsername: '',
          osPassword: '',
          password: password,
          remember: false);
    }

    cancel() {
      close();
      closeConnection();
    }

    return CustomAlertDialog(
      title: const Text('Вход по паролю'),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(text),
          const SizedBox(height: 14),
          TextField(
            controller: controller,
            obscureText: true,
            autofocus: true,
            decoration:
                const InputDecoration(labelText: 'Пароль этого компьютера'),
            onSubmitted: (_) => submit(),
          ),
        ],
      ),
      actions: [
        dialogButton('Закрыть', onPressed: cancel, isOutline: true),
        dialogButton('Войти', onPressed: submit),
      ],
      onSubmit: submit,
      onCancel: cancel,
    );
  });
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
  // a hung print service is waited for and killed: that takes more than a minute at worst
  for (var i = 0; i < 40; i++) {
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
  showToast('$title: компьютер не ответил за две минуты');
}

// ---------------------------------------------------------------- what the panel knows about each computer

/// For a row of the list: when the computer was last online, which program runs there (stale:
/// "behind" is our build older than the one for everybody, "old" a program without self-update),
/// and whether the panel can switch it on.
class RkzPeerInfo {
  final int last;
  final String rel;
  final String ver;
  final String stale;
  final bool wake;
  const RkzPeerInfo(this.last, this.rel, this.ver, this.stale, this.wake);
}

final rkzInfo = <String, RkzPeerInfo>{}.obs;

Future<void> rkzRefreshInfo() async {
  final got = await rkzPanel('api/client/peers');
  if (got is! Map || got['peers'] is! Map) return;
  int n(dynamic v) => v is int ? v : int.tryParse('$v') ?? 0;
  rkzInfo.assignAll((got['peers'] as Map).map((k, v) => MapEntry(
      '$k',
      RkzPeerInfo(n(v['last']), '${v['rel'] ?? ''}', '${v['ver'] ?? ''}',
          '${v['stale'] ?? ''}', v['wake'] == true))));
}

/// When something was, the short way: "сегодня 09:14", "вчера 17:40", "25.11 17:40", "25.11.2025".
String rkzWhen(int ts) {
  if (ts <= 0) return '';
  final t = DateTime.fromMillisecondsSinceEpoch(ts * 1000);
  final now = DateTime.now();
  String two(int x) => x.toString().padLeft(2, '0');
  final hm = '${two(t.hour)}:${two(t.minute)}';
  final days = DateTime(now.year, now.month, now.day)
      .difference(DateTime(t.year, t.month, t.day))
      .inDays;
  if (days == 0) return 'сегодня $hm';
  if (days == 1) return 'вчера $hm';
  if (t.year == now.year) return '${two(t.day)}.${two(t.month)} $hm';
  return '${two(t.day)}.${two(t.month)}.${t.year}';
}

String _rkzSpan(int sec) {
  final d = sec ~/ 86400, h = (sec % 86400) ~/ 3600, m = (sec % 3600) ~/ 60;
  if (d > 0) return '$d дн. $h ч';
  if (h > 0) return '$h ч $m мин';
  return '$m мин';
}

String _rkzGb(num bytes) {
  final gb = bytes / (1 << 30);
  return '${gb.toStringAsFixed(gb < 10 ? 1 : 0)} ГБ';
}

/// The mark of a program that did not update, empty for a current one.
String rkzStaleNote(String id) {
  final i = rkzInfo[id];
  if (i == null) return '';
  if (i.stale == 'behind') return 'не обновилась: ${i.rel}';
  if (i.stale == 'old') return 'старая программа ${i.ver}'.trim();
  return '';
}

/// The second line of a row in the list: who is connected, or, for a computer that is off, when it
/// was last online; then a program that did not update, then the note from the panel.
Widget rkzRowNote(String id, bool online, String note, Color? dim) {
  final spans = <TextSpan>[];
  void add(String text, Color? color) {
    if (text.isEmpty) return;
    if (spans.isNotEmpty) {
      spans.add(TextSpan(text: '  ·  ', style: TextStyle(color: dim)));
    }
    spans.add(TextSpan(text: text, style: TextStyle(color: color)));
  }

  final busy = rkzBusy[id];
  final info = rkzInfo[id];
  if (busy != null) {
    add(busy.isEmpty ? 'идёт сеанс' : 'занят: $busy', const Color(0xFFD9A441));
  } else if (!online && info != null && info.last > 0) {
    add('был в сети: ${rkzWhen(info.last)}', dim);
  }
  // our build that did not take the release stands out; the old program is on most computers
  // until the installer is run there once, so it is only named
  add(rkzStaleNote(id),
      info?.stale == 'behind' ? const Color(0xFFC26A4A) : dim);
  add(note, dim);
  if (spans.isEmpty) return const SizedBox.shrink();
  return Text.rich(TextSpan(children: spans),
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: const TextStyle(fontSize: 12));
}

/// Switches a computer on that is off. The panel sends the signal itself in its own network and
/// asks a computer that is on next to it everywhere else.
Future<void> rkzWake(String id) async {
  final got = await rkzPanel('api/client/wake', body: {'peer': id});
  if (got is! Map) {
    showToast('Включение: панель не ответила');
    return;
  }
  BotToast.showText(
      text: '${got['how'] ?? ''}', duration: const Duration(seconds: 8));
}

/// The card of a computer: what the panel and the service on that computer know about it.
Future<void> rkzShowCard(String id) async {
  final got = await rkzPanel('api/client/card', body: {'peer': id});
  if (got is! Map || got['id'] == null) {
    showToast('Сведения о компьютере: панель не ответила');
    return;
  }
  String s(String k) => '${got[k] ?? ''}';
  int n(String k) => got[k] is int ? got[k] : int.tryParse(s(k)) ?? 0;
  final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;
  final online = got['online'] == true;
  final rows = <(String, String)>[];
  void row(String label, String value) {
    if (value.trim().isNotEmpty) rows.add((label, value));
  }

  row('Предприятие', s('enterprise'));
  row('Имя компьютера', s('hostname'));
  row('Учётная запись', s('user'));
  // what the service reports is fresh while the computer is on: it reports every ten minutes
  final sysAt = n('sys_at');
  final fresh = online && sysAt > 0 && now - sysAt < 30 * 60;
  if (fresh) row('Сейчас в Windows', s('win_user').isEmpty ? 'никто не вошёл' : s('win_user'));
  final busy = got['busy'];
  if (online) {
    row('В сети', busy == null ? 'да' : 'да, идёт сеанс${'$busy'.isEmpty ? '' : ': $busy'}');
  } else {
    row('В сети', n('last') > 0 ? 'нет, был ${rkzWhen(n('last'))}' : 'нет');
  }
  final boot = n('boot');
  if (fresh && boot > 0) {
    row('Без перезагрузки', '${_rkzSpan(now - boot)} (включён ${rkzWhen(boot)})');
  }
  if (n('total') > 0) {
    final free = n('free'), total = n('total');
    row('Диск ${s('disk')}',
        'свободно ${_rkzGb(free)} из ${_rkzGb(total)}${free < total / 10 ? ', мало места' : ''}');
  }
  row('Windows', s('os'));
  row('Процессор', s('cpu'));
  row('Память', s('memory'));
  row('Адрес в сети', s('ip'));
  row('Сетевая карта', s('mac'));
  var program = s('release').isNotEmpty ? 'выпуск ${s('release')}' : s('version');
  if (s('stale') == 'behind') {
    program += ', не обновилась (для всех ${s('stable')})';
  } else if (s('stale') == 'old') {
    program += ', старая: нужен установщик';
  }
  row('Программа', program);
  row('ID', s('id'));
  final foot = sysAt > 0
      ? 'Сведения службы компьютера от ${rkzWhen(sysAt)}.'
      : 'Служба этого компьютера о себе не сообщает: на нём программа до выпуска 1.9.25.';

  gFFI.dialogManager.show((setState, close, context) {
    final dim = Theme.of(context).textTheme.titleLarge?.color?.withOpacity(0.6);
    return CustomAlertDialog(
      title: Text(s('name')),
      content: SizedBox(
        width: 480,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            for (final r in rows)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 3),
                child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  SizedBox(
                      width: 150,
                      child: Text(r.$1, style: TextStyle(fontSize: 13, color: dim))),
                  Expanded(
                      child: SelectableText(r.$2,
                          style: const TextStyle(fontSize: 13, fontWeight: FontWeight.w500))),
                ]),
              ),
            const SizedBox(height: 10),
            Text(foot, style: TextStyle(fontSize: 12, color: dim)),
          ],
        ),
      ),
      actions: [dialogButton('Закрыть', onPressed: close)],
      onCancel: close,
    );
  });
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

/// Guards the session menu items the owner had removed (make_menu.py). False: they are not shown.
const bool kRkzRemoved = false;
