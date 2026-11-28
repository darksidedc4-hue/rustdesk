// rkz: the Windows clipboard, the part the program needs for files dropped on a remote screen.

import 'dart:ffi';

import 'package:win32/win32.dart' as w;

const _kDropFilesHeader = 20; // DROPFILES: pFiles, pt.x, pt.y, fNC, fWide, four bytes each
const _kGmemMoveableZero = 0x0042;
const _kCfHdrop = 15;

/// Puts the files on the clipboard the way "Copy" in Explorer does. True when they are there.
bool rkzClipboardSetFiles(List<String> paths) {
  if (paths.isEmpty) return false;
  // the list: every path in UTF-16 with a zero after it, and one more zero after the last
  final units = <int>[];
  for (final p in paths) {
    units.addAll(p.codeUnits);
    units.add(0);
  }
  units.add(0);
  final mem =
      w.GlobalAlloc(_kGmemMoveableZero, _kDropFilesHeader + units.length * 2);
  if (mem.address == 0) return false;
  final p = w.GlobalLock(mem);
  if (p.address == 0) {
    w.GlobalFree(mem);
    return false;
  }
  final head = p.cast<Uint32>();
  head[0] = _kDropFilesHeader; // where the list starts
  head[4] = 1; // the list is in UTF-16
  final list = Pointer<Uint16>.fromAddress(p.address + _kDropFilesHeader);
  for (var i = 0; i < units.length; i++) {
    list[i] = units[i];
  }
  w.GlobalUnlock(mem);
  if (w.OpenClipboard(0) == 0) {
    w.GlobalFree(mem);
    return false;
  }
  w.EmptyClipboard();
  // once the clipboard has taken the memory it owns it; it is ours to free only on failure
  final ok = w.SetClipboardData(_kCfHdrop, mem.address) != 0;
  w.CloseClipboard();
  if (!ok) w.GlobalFree(mem);
  return ok;
}
