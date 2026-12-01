// rkz: the "auto" view of a remote screen. No Flutter here, so the rule can be run on its own.
import 'dart:math';

/// A remote screen shrunk below this share of its comfortable size is taken as too small to read.
const double kRkzAutoSmall = 0.75;

/// The scale (window points per remote pixel) the "auto" view shows a remote screen at.
///
/// The comfortable size is the one where the other computer's text is as large as this computer's
/// own: `1 / remoteDensity`, the other computer's Windows scaling being `remoteDensity` (1.75 for
/// 175%). Where the whole screen fits the window at no less than [kRkzAutoSmall] of that size, it is
/// shown whole, as "adaptive" does. The pair of computers decides, not the window of the moment: a
/// screen that fits when the window is maximized stays whole in a small window too, which is how it
/// was before. Only where even the whole local screen ([screenW] x [screenH], 0 when unknown) cannot
/// show it large enough, a high-density laptop looking at a large monitor, the comfortable size is
/// taken and the picture follows the pointer.
double rkzAutoScale({
  required double winW,
  required double winH,
  required int dispW,
  required int dispH,
  required double remoteDensity,
  double screenW = 0,
  double screenH = 0,
}) {
  if (winW <= 0 || winH <= 0 || dispW <= 0 || dispH <= 0) return 1.0;
  final fit = min(winW / dispW, winH / dispH);
  final comfort = 1.0 / max(remoteDensity, 1.0);
  final best = screenW > 0 && screenH > 0
      ? max(fit, min(screenW / dispW, screenH / dispH))
      : fit;
  if (best >= comfort * kRkzAutoSmall) return fit;
  return max(fit, comfort);
}
