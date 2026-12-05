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
/// [ask]: the computer is entered by its own password, set in the panel for computers that have
/// the right to enter others; the person is asked for it and the request repeats with [enterPw].
Future<({String pass, String why, bool manual, bool ask})> rkzSecret(String id,
    {String enterPw = ''}) async {
  final peer = id.replaceAll(' ', '');
  // a password for entering this computer remembered earlier goes with the request by itself; one the
  // panel no longer takes is forgotten, and the person is asked again
  final saved = enterPw.isEmpty ? _rkzEnterSaved(peer) : '';
  final pw = enterPw.isNotEmpty ? enterPw : saved;
  forget(dynamic got) {
    if (saved.isNotEmpty && got is Map && got['locked'] != true) {
      _rkzEnterSave(peer, '');
    }
  }
  var why = 'Войдите в учётную запись: подключаться можно только под учёткой '
      'администратора или с компьютера, которому в панели дано право входа.';
  if (bind.mainGetLocalOption(key: 'access_token').isNotEmpty) {
    // this computer is named too: the person at the other one sees its name from the panel
    final got = await rkzPanel('api/client/pass', body: {
      'peer': peer,
      'me': {'id': await bind.mainGetMyId(), 'uuid': await bind.mainGetUuid()},
      if (pw.isNotEmpty) 'enter_pw': pw,
    });
    final pass = got is Map ? '${got['pass'] ?? ''}' : '';
    if (pass.isNotEmpty) {
      return (pass: pass, why: '', manual: false, ask: false);
    }
    if (got is Map && '${got['why'] ?? ''}'.isNotEmpty) why = '${got['why']}';
    // entered by its own password: the same question would come back if asked as this computer
    if (got is Map && got['enter_pw'] == true) {
      forget(got);
      return (pass: '', why: why, manual: false, ask: got['locked'] != true);
    }
    // asked as this computer the answer would be the same
    if (got is Map && got['manual'] == true) {
      return (pass: '', why: why, manual: true, ask: false);
    }
  }
  // without an account, or when the account may not: as this computer
  final got = await _rkzRequest('api/machine/pass', body: {
    'peer': peer,
    'id': await bind.mainGetMyId(),
    'uuid': await bind.mainGetUuid(),
    if (pw.isNotEmpty) 'enter_pw': pw,
  });
  final pass = got is Map ? '${got['pass'] ?? ''}' : '';
  if (pass.isNotEmpty) return (pass: pass, why: '', manual: false, ask: false);
  if (got is Map && got['enter_pw'] == true) {
    forget(got);
    return (
      pass: '',
      why: '${got['why'] ?? why}',
      manual: false,
      ask: got['locked'] != true
    );
  }
  if (got is Map && got['manual'] == true) {
    return (pass: '', why: '${got['why'] ?? why}', manual: true, ask: false);
  }
  if (got == null) why = 'Панель не отвечает, пропуск взять негде.';
  return (pass: '', why: why, manual: false, ask: false);
}

/// The password for entering the computer [peer] remembered on this one ('' when none), and saving it
/// ('' forgets). Kept encrypted by the program (ui_interface.rs, RKZ_SAVED_ENTER).
String _rkzEnterSaved(String peer) =>
    bind.mainGetLocalOption(key: 'rkz-enter-pw-$peer');

void _rkzEnterSave(String peer, String password) =>
    bind.mainSetLocalOption(key: 'rkz-enter-pw-$peer', value: password);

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
    if (got.ask) {
      _rkzAsked.remove(key);
      _rkzEnterDialog(sessionId, peerId, dm, '');
      return;
    }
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

/// A computer that has the right to enter others is itself entered by a password set in the
/// panel. The panel checks it and only then gives a pass; [text] is why the previous try failed.
void _rkzEnterDialog(SessionID sessionId, String peerId,
    OverlayDialogManager dm, String text) {
  final controller = TextEditingController();
  // the choice is remembered: who once declined to keep the password is not offered a ticked box again
  var remember = bind.mainGetLocalOption(key: 'rkz-enter-remember') != 'N';
  dm.dismissAll();
  dm.show((setState, close, context) {
    submit() async {
      final password = controller.text;
      if (password.isEmpty) return;
      close();
      dm.showLoading('Проверяю пароль…', onCancel: closeConnection);
      final got = await rkzSecret(peerId, enterPw: password);
      dm.dismissAll();
      if (got.pass.isNotEmpty) {
        bind.mainSetLocalOption(
            key: 'rkz-enter-remember', value: remember ? '' : 'N');
        _rkzEnterSave(peerId.replaceAll(' ', ''), remember ? password : '');
        // typing took time: a request from the computer right after this login means it refused the pass
        _rkzAsked[sessionId.toString()] = DateTime.now();
        bind.sessionLogin(
            sessionId: sessionId,
            osUsername: '',
            osPassword: '',
            password: got.pass,
            remember: false);
        return;
      }
      if (got.ask) {
        _rkzEnterDialog(sessionId, peerId, dm, got.why);
        return;
      }
      dm.show((setState, close, context) => CustomAlertDialog(
            title: const Text('Нет доступа'),
            content: Text(got.why),
            actions: [
              dialogButton('Закрыть', onPressed: () {
                close();
                closeConnection();
              }),
            ],
          ));
    }

    cancel() {
      close();
      closeConnection();
    }

    return CustomAlertDialog(
      title: const Text('Пароль для входа'),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(text.isEmpty
              ? 'К этому компьютеру подключаются по паролю. Его задаёт главный администратор в панели.'
              : text),
          const SizedBox(height: 14),
          TextField(
            controller: controller,
            obscureText: true,
            autofocus: true,
            decoration: const InputDecoration(labelText: 'Пароль для входа'),
            onSubmitted: (_) => submit(),
          ),
          const SizedBox(height: 6),
          InkWell(
            onTap: () => setState(() => remember = !remember),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Checkbox(
                  value: remember,
                  onChanged: (v) => setState(() => remember = v ?? false),
                ),
                const Flexible(
                    child: Text('Запомнить пароль на этом компьютере')),
              ],
            ),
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

// ---------------------------------------------------------------- ready commands

/// The output of a command without the line with its exit code, when it went well.
String _rkzCleanOut(String out) {
  final t = out.replaceFirst(RegExp(r'^код завершения 0\r?\n?'), '').trim();
  return t.isEmpty ? 'Готово.' : t;
}

/// Open floating windows of commands: session -> its overlay entry.
final _rkzCommandPanels = <String, OverlayEntry>{};

/// The window of ready commands for the computer of the open session (the owner, 06.12: a floating
/// window at the side, not a dialog, so that the work on that computer goes on). The button on the
/// session toolbar opens and closes it. The list is kept in the panel (section «Команды»), the
/// service on that computer runs the chosen command and the result is shown here.
Future<void> rkzCommandsDialog(String id, OverlayDialogManager dm) async {
  // a window closed together with its session is no longer mounted: then a new one opens
  final open = _rkzCommandPanels.remove(id);
  if (open != null && open.mounted) {
    open.remove();
    return;
  }
  final overlay = dm.rkzOverlay;
  if (overlay == null) return;
  final got = await rkzPanel('api/client/commands');
  if (got is! List) {
    showToast('Команды: панель не ответила');
    return;
  }
  final cmds = got.whereType<Map>().toList();
  if (cmds.isEmpty) {
    showToast('Команд в панели пока нет');
    return;
  }
  if (_rkzCommandPanels.containsKey(id)) return;
  late OverlayEntry entry;
  entry = OverlayEntry(
      builder: (context) => _RkzCommandsPanel(
          id: id,
          cmds: cmds,
          onClose: () {
            if (_rkzCommandPanels[id] == entry) _rkzCommandPanels.remove(id);
            if (entry.mounted) entry.remove();
          }));
  _rkzCommandPanels[id] = entry;
  overlay.insert(entry);
}

class _RkzCommandsPanel extends StatefulWidget {
  final String id;
  final List<Map> cmds;
  final VoidCallback onClose;
  const _RkzCommandsPanel(
      {required this.id, required this.cmds, required this.onClose});

  @override
  State<_RkzCommandsPanel> createState() => _RkzCommandsPanelState();
}

class _RkzCommandsPanelState extends State<_RkzCommandsPanel> {
  static const double _width = 400;
  Offset? _pos;
  bool _folded = false;
  String _running = '';
  String _outTitle = '';
  String _out = '';
  bool _bad = false;

  void _upd(VoidCallback f) {
    if (mounted) setState(f);
  }

  Future<void> _run(Map c) async {
    if (_running.isNotEmpty) return;
    _upd(() {
      _running = '${c['id']}';
      _outTitle = '${c['title']}';
      _out = 'Отправлено, жду компьютер…';
      _bad = false;
    });
    final r = await rkzPanel('api/client/command',
        body: {'peer': widget.id.replaceAll(' ', ''), 'cmd': c['id']});
    if (r is! Map || r['ok'] != true) {
      _upd(() {
        _running = '';
        _bad = true;
        _out = r is Map && r['error'] != null
            ? '${r['error']}'
            : 'Панель не приняла команду';
      });
      return;
    }
    final limit = (c['limit'] is int ? c['limit'] as int : 120) + 60;
    final until = DateTime.now().add(Duration(seconds: limit));
    while (mounted && DateTime.now().isBefore(until)) {
      await Future.delayed(const Duration(seconds: 3));
      final st =
          await rkzPanel('api/client/action/state', body: {'id': r['id']});
      if (st is! Map) continue;
      if (st['state'] == 'done' || st['state'] == 'fail') {
        _upd(() {
          _running = '';
          _bad = st['state'] == 'fail';
          _out = _rkzCleanOut('${st['result'] ?? ''}');
        });
        return;
      }
      if (st['state'] == 'sent' && _out != 'Выполняется…') {
        _upd(() => _out = 'Выполняется…');
      }
    }
    _upd(() {
      _running = '';
      _bad = true;
      _out = 'Компьютер не ответил вовремя. Итог появится в панели, '
          'в разделе «Действия».';
    });
  }

  @override
  Widget build(BuildContext context) {
    final screen = MediaQuery.of(context).size;
    final theme = Theme.of(context);
    final dim = theme.textTheme.titleLarge?.color?.withOpacity(0.6);
    final line = (dim ?? Colors.grey).withOpacity(0.25);
    // at first at the right edge, below the session toolbar
    var pos = _pos ?? Offset(screen.width - _width - 16, 64);
    final height = (screen.height - 80).clamp(160.0, 640.0);
    pos = Offset(pos.dx.clamp(0.0, (screen.width - _width).clamp(0.0, double.infinity)),
        pos.dy.clamp(0.0, (screen.height - 48).clamp(0.0, double.infinity)));

    final groups = <String, List<Map>>{};
    for (final c in widget.cmds) {
      groups.putIfAbsent('${c['grp'] ?? ''}', () => []).add(c);
    }

    final head = GestureDetector(
      behavior: HitTestBehavior.opaque,
      onPanUpdate: (d) => setState(() => _pos = pos + d.delta),
      onDoubleTap: () => setState(() => _folded = !_folded),
      child: MouseRegion(
        cursor: SystemMouseCursors.move,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(14, 10, 6, 10),
          child: Row(children: [
            const Expanded(
                child: Text('Команды',
                    style:
                        TextStyle(fontSize: 15, fontWeight: FontWeight.w700))),
            if (_running.isNotEmpty && _folded)
              Padding(
                  padding: const EdgeInsets.only(right: 6),
                  child: Text('выполняется…',
                      style: TextStyle(fontSize: 12, color: dim))),
            IconButton(
                tooltip: _folded ? 'Развернуть' : 'Свернуть',
                iconSize: 18,
                visualDensity: VisualDensity.compact,
                onPressed: () => setState(() => _folded = !_folded),
                icon: Icon(_folded ? Icons.unfold_more : Icons.unfold_less)),
            IconButton(
                tooltip: 'Закрыть',
                iconSize: 18,
                visualDensity: VisualDensity.compact,
                onPressed: widget.onClose,
                icon: const Icon(Icons.close)),
          ]),
        ),
      ),
    );

    final list = ListView(
      padding: const EdgeInsets.fromLTRB(14, 0, 10, 8),
      children: [
        for (final g in groups.entries) ...[
          Padding(
            padding: const EdgeInsets.only(top: 10, bottom: 2),
            child: Text(g.key.isEmpty ? 'Прочее' : g.key,
                style: TextStyle(
                    fontSize: 12, color: dim, fontWeight: FontWeight.w700)),
          ),
          for (final c in g.value)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 4),
              child: Row(children: [
                Expanded(
                  child: Tooltip(
                    message: '${c['note'] ?? ''}',
                    waitDuration: const Duration(milliseconds: 700),
                    child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text('${c['title']}',
                              style: const TextStyle(
                                  fontSize: 13, fontWeight: FontWeight.w600)),
                          if ('${c['note'] ?? ''}'.isNotEmpty)
                            Text('${c['note']}',
                                maxLines: 2,
                                overflow: TextOverflow.ellipsis,
                                style: TextStyle(fontSize: 11.5, color: dim)),
                        ]),
                  ),
                ),
                const SizedBox(width: 8),
                SizedBox(
                  height: 28,
                  child: OutlinedButton(
                    style: OutlinedButton.styleFrom(
                        padding: const EdgeInsets.symmetric(horizontal: 10),
                        textStyle: const TextStyle(fontSize: 12)),
                    onPressed: _running.isEmpty ? () => _run(c) : null,
                    child: Text(
                        _running == '${c['id']}' ? 'Идёт…' : 'Выполнить'),
                  ),
                ),
              ]),
            ),
        ],
      ],
    );

    final result = _outTitle.isEmpty
        ? null
        : Container(
            constraints: BoxConstraints(maxHeight: height * 0.45),
            decoration:
                BoxDecoration(border: Border(top: BorderSide(color: line))),
            padding: const EdgeInsets.fromLTRB(14, 8, 8, 10),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                Row(children: [
                  Expanded(
                      child: Text(_outTitle,
                          style: const TextStyle(
                              fontSize: 13, fontWeight: FontWeight.w600))),
                  if (_running.isEmpty)
                    IconButton(
                        tooltip: 'Скрыть итог',
                        iconSize: 16,
                        visualDensity: VisualDensity.compact,
                        onPressed: () => setState(() => _outTitle = ''),
                        icon: const Icon(Icons.close)),
                ]),
                const SizedBox(height: 4),
                Flexible(
                  child: SingleChildScrollView(
                    child: SelectableText(_out,
                        style: TextStyle(
                            fontSize: 12,
                            fontFamily: 'Consolas',
                            color: _bad ? const Color(0xFFC0392B) : null)),
                  ),
                ),
              ],
            ),
          );

    // ExcludeFocus: the keyboard stays with the remote screen, the window only takes clicks
    return Positioned(
      left: pos.dx,
      top: pos.dy,
      child: ExcludeFocus(
        child: MouseRegion(
          cursor: SystemMouseCursors.basic,
          child: Material(
            elevation: 12,
            color: theme.dialogBackgroundColor,
            borderRadius: BorderRadius.circular(12),
            clipBehavior: Clip.antiAlias,
            child: SizedBox(
              width: _width,
              height: _folded ? null : height,
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  head,
                  if (!_folded) ...[
                    Divider(height: 1, color: line),
                    Expanded(child: list),
                    if (result != null) result,
                  ],
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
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

/// The state of a computer in its row of the list: on, busy (who is connected) or off (and when
/// it was last online).
Widget rkzRowStatus(String id, bool online, bool dark, Color? dim) {
  Widget chip(String text, Color color) => Container(
      padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 3),
      decoration: BoxDecoration(
          color: color.withOpacity(0.16),
          borderRadius: BorderRadius.circular(10)),
      child: Text(text,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(
              fontSize: 12, fontWeight: FontWeight.w600, color: color)));
  final busy = rkzBusy[id];
  if (busy != null) {
    return chip(busy.isEmpty ? 'идёт сеанс' : 'занят: $busy',
        dark ? const Color(0xFFD9A441) : const Color(0xFF94670F));
  }
  if (online) {
    return chip(
        'в сети', dark ? const Color(0xFF5BBF85) : const Color(0xFF23804A));
  }
  final last = rkzInfo[id]?.last ?? 0;
  return Text(last > 0 ? 'не в сети  ·  ${rkzWhen(last)}' : 'не в сети',
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: TextStyle(fontSize: 12, color: dim));
}

/// Under the name of a computer: a program that did not update, as a small tag (our build that did
/// not take the release stands out; the old program is only named), then the note from the panel.
Widget rkzRowTags(String id, String note, Color? dim) {
  final info = rkzInfo[id];
  final behind = info?.stale == 'behind';
  final tag = info == null
      ? ''
      : behind
          ? 'не обновилась: ${info.rel}'
          : info.stale == 'old'
              ? 'старая ${info.ver}'.trim()
              : '';
  if (tag.isEmpty && note.isEmpty) return const SizedBox.shrink();
  final color = behind ? const Color(0xFFC26A4A) : dim;
  return Row(mainAxisSize: MainAxisSize.min, children: [
    if (tag.isNotEmpty)
      Container(
          margin: EdgeInsets.only(top: 2, right: note.isEmpty ? 0 : 8),
          padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
          decoration: BoxDecoration(
              border:
                  Border.all(color: (color ?? Colors.grey).withOpacity(0.4)),
              borderRadius: BorderRadius.circular(6)),
          child: Text(tag, style: TextStyle(fontSize: 11, color: color))),
    if (note.isNotEmpty)
      Flexible(
          child: Text(note,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(fontSize: 12, color: dim))),
  ]);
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
  // what the panel thinks needs attention: little room, long without a restart, a printer in trouble
  if (got['alerts'] is List && (got['alerts'] as List).isNotEmpty) {
    row('Внимание', (got['alerts'] as List).map((e) => '$e').join('\n'));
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
