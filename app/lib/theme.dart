import 'package:cupertino_ui/cupertino_ui.dart';

import 'models.dart';

/// Design tokens from docs/UI_UX_DESIGN.md §7.
class Ic {
  static const accent = CupertinoDynamicColor.withBrightness(color: Color(0xFF007AFF), darkColor: Color(0xFF0A84FF));
  static const ok = CupertinoDynamicColor.withBrightness(color: Color(0xFF34C759), darkColor: Color(0xFF30D158));
  static const warn = CupertinoDynamicColor.withBrightness(color: Color(0xFFFF9500), darkColor: Color(0xFFFF9F0A));
  static const off = CupertinoDynamicColor.withBrightness(color: Color(0xFF8E8E93), darkColor: Color(0xFF8E8E93));
  /// Only for live capture or control.
  static const live = CupertinoDynamicColor.withBrightness(color: Color(0xFFFF3B30), darkColor: Color(0xFFFF453A));
  static const bg = CupertinoColors.systemGroupedBackground;
  static const card = CupertinoColors.secondarySystemGroupedBackground;
  static const label = CupertinoColors.label;
  static const secondary = CupertinoColors.secondaryLabel;
  static const tertiary = CupertinoColors.tertiaryLabel;
  static const separator = CupertinoColors.separator;

  static const family = 'Inter';

  /// Inter is a variable font: weight and optical size are set as axes.
  /// No colour = the surrounding text colour. Dynamic colours must be
  /// resolved with [Resolve.on] before use.
  static TextStyle text(double size, double height, FontWeight weight, {Color? color, double? spacing}) =>
      TextStyle(
        fontFamily: family,
        fontSize: size,
        height: height / size,
        fontWeight: weight,
        letterSpacing: spacing,
        color: color,
        fontVariations: [
          FontVariation('wght', weight.value.toDouble()),
          FontVariation('opsz', size.clamp(14, 32).toDouble()),
        ],
      );

  static final largeTitle = text(34, 41, FontWeight.w700, spacing: 0.2);
  static final title2 = text(22, 28, FontWeight.w700);
  static final title3 = text(20, 25, FontWeight.w600);
  static final headline = text(17, 22, FontWeight.w600);
  static final body = text(17, 22, FontWeight.w400);
  static final callout = text(16, 21, FontWeight.w400);
  static final subhead = text(15, 20, FontWeight.w400, color: secondary);
  static final footnote = text(13, 18, FontWeight.w400, color: secondary);
  static final caption = text(12, 16, FontWeight.w500, color: secondary);
  static final code = text(40, 48, FontWeight.w600, spacing: 2).copyWith(
    fontFeatures: const [FontFeature.tabularFigures()],
  );

  static CupertinoThemeData theme(Brightness? brightness) => CupertinoThemeData(
        brightness: brightness,
        primaryColor: accent,
        scaffoldBackgroundColor: bg,
        barBackgroundColor: const CupertinoDynamicColor.withBrightness(
          color: Color(0xE6F2F2F7),
          darkColor: Color(0xE6000000),
        ),
        textTheme: CupertinoTextThemeData(
          primaryColor: accent,
          textStyle: body.copyWith(color: label),
          actionTextStyle: body.copyWith(color: accent),
          navTitleTextStyle: headline.copyWith(color: label),
          navLargeTitleTextStyle: largeTitle.copyWith(color: label),
          navActionTextStyle: body.copyWith(color: accent),
          tabLabelTextStyle: text(10, 12, FontWeight.w500, color: secondary),
        ),
      );

  // Continuous-corner radii.
  static const rControl = 10.0;
  static const rCard = 12.0;
  static const rSheet = 14.0;
  static const rHud = 16.0;
}

extension Resolve on TextStyle {
  /// Resolves a light/dark colour for the current theme.
  TextStyle on(BuildContext context) => color is CupertinoDynamicColor
      ? copyWith(color: CupertinoDynamicColor.resolve(color!, context))
      : this;

  TextStyle tint(Color c, BuildContext context) => copyWith(color: CupertinoDynamicColor.resolve(c, context));
}

/// The rounded-square device icon used in lists (like iOS Settings icons).
class DeviceGlyph extends StatelessWidget {
  const DeviceGlyph({super.key, required this.platform, this.laptop = false, this.online = true, this.size = 30});

  final Platform platform;
  final bool laptop;
  final bool online;
  final double size;

  IconData get icon => switch (platform) {
        Platform.android => CupertinoIcons.device_phone_portrait,
        Platform.windows || Platform.linux => laptop ? CupertinoIcons.device_laptop : CupertinoIcons.desktopcomputer,
        Platform.other => CupertinoIcons.device_desktop,
      };

  @override
  Widget build(BuildContext context) {
    final colors = online
        ? const [Color(0xFF409CFF), Color(0xFF006EF0)]
        : const [Color(0xFFAEAEB2), Color(0xFF8E8E93)];
    return AnimatedContainer(
      duration: const Duration(milliseconds: 300),
      curve: Curves.easeOutCubic,
      width: size,
      height: size,
      decoration: ShapeDecoration(
        shape: ContinuousRectangleBorder(borderRadius: BorderRadius.circular(size * 0.45)),
        gradient: LinearGradient(begin: Alignment.topCenter, end: Alignment.bottomCenter, colors: colors),
      ),
      child: Icon(icon, color: CupertinoColors.white, size: size * 0.62),
    );
  }
}

/// A small coloured dot: connected, offline, live.
class Dot extends StatelessWidget {
  const Dot({super.key, required this.color, this.size = 8});
  final Color color;
  final double size;

  @override
  Widget build(BuildContext context) => AnimatedContainer(
        duration: const Duration(milliseconds: 250),
        width: size,
        height: size,
        decoration: BoxDecoration(color: CupertinoDynamicColor.resolve(color, context), shape: BoxShape.circle),
      );
}

/// A filled, rounded button in the accent colour (or tinted, when [tinted]).
class PillButton extends StatelessWidget {
  const PillButton({super.key, required this.label, required this.onPressed, this.icon, this.tinted = false});

  final String label;
  final IconData? icon;
  final VoidCallback? onPressed;
  final bool tinted;

  @override
  Widget build(BuildContext context) {
    final accent = CupertinoDynamicColor.resolve(Ic.accent, context);
    final fg = tinted ? accent : CupertinoColors.white;
    return CupertinoButton(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 13),
      color: tinted ? accent.withValues(alpha: 0.14) : accent,
      borderRadius: BorderRadius.circular(Ic.rCard),
      onPressed: onPressed,
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (icon != null) ...[Icon(icon, size: 19, color: fg), const SizedBox(width: 8)],
          Flexible(child: Text(label, style: Ic.headline.copyWith(color: fg), overflow: TextOverflow.ellipsis)),
        ],
      ),
    );
  }
}

/// Status line for a device: "Connected · 64%" / "Offline".
String deviceStatus(Device d) {
  if (!d.paired) return platformName(d.info.platform);
  if (!d.online) return 'Offline';
  final parts = <String>['Connected'];
  final s = d.state;
  if (s != null) {
    if (s.locked) parts.add('Locked');
    if (s.battery != null) parts.add('${s.battery}%${s.charging ? ' ⚡' : ''}');
    if (s.headphones) parts.add('Earbuds');
  }
  return parts.join(' · ');
}

bool looksLikeLaptop(Device d) => d.info.platform != Platform.android && d.state?.battery != null;
