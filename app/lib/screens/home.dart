import 'package:cupertino_ui/cupertino_ui.dart';

import '../core.dart';
import '../main.dart';
import '../models.dart';
import '../theme.dart';
import 'device.dart';
import 'settings.dart';
import 'setup.dart';

class HomeScreen extends StatefulWidget {
  const HomeScreen({super.key});

  @override
  State<HomeScreen> createState() => _HomeScreenState();
}

class _HomeScreenState extends State<HomeScreen> with WidgetsBindingObserver {
  bool _checkedSetup = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    WidgetsBinding.instance.addPostFrameCallback((_) => _maybeShowSetup());
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState s) {
    if (s == AppLifecycleState.resumed) AppScope.read(context).refresh();
  }

  Future<void> _maybeShowSetup() async {
    if (_checkedSetup) return;
    _checkedSetup = true;
    final items = await SetupItem.load();
    final skipped = await CoreChannel.call<bool>('getFlag', 'setup_skipped') ?? false;
    if (!mounted || skipped || items.every((i) => i.done)) return;
    await Navigator.of(context).push(CupertinoPageRoute<void>(
      fullscreenDialog: true,
      builder: (_) => const SetupScreen(firstRun: true),
    ));
  }

  @override
  Widget build(BuildContext context) {
    final s = AppScope.of(context);
    return CupertinoPageScaffold(
      child: CustomScrollView(
        physics: const BouncingScrollPhysics(parent: AlwaysScrollableScrollPhysics()),
        slivers: [
          CupertinoSliverNavigationBar(
            largeTitle: const Text('Intercourse'),
            border: null,
            trailing: CupertinoButton(
              padding: EdgeInsets.zero,
              onPressed: () => Navigator.of(context).push(CupertinoPageRoute<void>(builder: (_) => const SettingsScreen())),
              child: const Icon(CupertinoIcons.gear_alt, size: 26),
            ),
          ),
          CupertinoSliverRefreshControl(onRefresh: () async {
            await s.refresh();
            await s.discover();
          }),
          SliverSafeArea(
            top: false,
            sliver: SliverList.list(children: [
              if (s.problem != null) _Banner(text: s.problem!),
              _ThisPhoneCard(state: s),
              _Paired(state: s),
              _Nearby(state: s),
              if (s.transfers.isNotEmpty) _Transfers(state: s),
              const SizedBox(height: 24),
            ]),
          ),
        ],
      ),
    );
  }
}

class _Banner extends StatelessWidget {
  const _Banner({required this.text});
  final String text;

  @override
  Widget build(BuildContext context) {
    final warn = CupertinoDynamicColor.resolve(Ic.warn, context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 0),
      child: Container(
        padding: const EdgeInsets.all(14),
        decoration: ShapeDecoration(
          color: warn.withValues(alpha: 0.14),
          shape: ContinuousRectangleBorder(borderRadius: BorderRadius.circular(Ic.rCard * 2)),
        ),
        child: Row(children: [
          Icon(CupertinoIcons.exclamationmark_triangle_fill, color: warn, size: 20),
          const SizedBox(width: 10),
          Expanded(child: Text(text, style: Ic.subhead.tint(Ic.label, context))),
        ]),
      ),
    );
  }
}

/// Something running for another device, with a Stop button:
/// "Playing sound from Desktop", "Camera & mic in use by Desktop".
class _LiveBanner extends StatelessWidget {
  const _LiveBanner({required this.icon, required this.text, required this.onStop, this.color = Ic.accent});
  final IconData icon;
  final String text;
  final VoidCallback onStop;
  final Color color;

  @override
  Widget build(BuildContext context) {
    final tint = CupertinoDynamicColor.resolve(color, context);
    return Container(
      padding: const EdgeInsets.fromLTRB(12, 8, 6, 8),
      decoration: ShapeDecoration(
        color: tint.withValues(alpha: 0.12),
        shape: ContinuousRectangleBorder(borderRadius: BorderRadius.circular(Ic.rControl * 2)),
      ),
      child: Row(children: [
        Icon(icon, size: 20, color: tint),
        const SizedBox(width: 10),
        Expanded(
          child: Text(text, style: Ic.subhead.tint(Ic.label, context), overflow: TextOverflow.ellipsis),
        ),
        CupertinoButton(
          padding: const EdgeInsets.symmetric(horizontal: 10),
          minimumSize: const Size(30, 30),
          onPressed: onStop,
          child: Text('Stop', style: Ic.text(15, 20, FontWeight.w600).copyWith(color: tint)),
        ),
      ]),
    );
  }
}

/// What this phone is doing for the other devices right now.
class _Live extends StatelessWidget {
  const _Live({required this.state});
  final AppState state;

  @override
  Widget build(BuildContext context) {
    final from = state.playingFrom.map(state.nameOf).toList();
    final camera = state.cameraTo;
    final screen = state.screenTo;
    return Column(children: [
      if (screen != null)
        Padding(
          padding: const EdgeInsets.only(top: 14),
          child: _LiveBanner(
            icon: CupertinoIcons.rectangle_on_rectangle,
            color: Ic.live,
            text: 'Screen shared with ${state.nameOf(screen)}',
            onStop: state.stopScreen,
          ),
        ),
      if (camera != null)
        Padding(
          padding: const EdgeInsets.only(top: 14),
          child: _LiveBanner(
            icon: CupertinoIcons.videocam_fill,
            color: Ic.ok,
            text: '${state.cameraMic ? 'Camera & mic' : 'Camera'} in use by ${state.nameOf(camera)}',
            onStop: state.stopCamera,
          ),
        ),
      if (from.isNotEmpty)
        Padding(
          padding: const EdgeInsets.only(top: 14),
          child: _LiveBanner(
            icon: CupertinoIcons.headphones,
            text: 'Playing sound from ${from.length == 1 ? from.first : '${from.length} devices'}',
            onStop: () async {
              for (final id in List.of(state.playingFrom)) {
                final err = await state.wantSound(id, false);
                if (err != null) state.toast("Couldn't stop: $err");
              }
            },
          ),
        ),
    ]);
  }
}

class _ThisPhoneCard extends StatelessWidget {
  const _ThisPhoneCard({required this.state});
  final AppState state;

  String get _summary {
    final on = state.online.map((d) => d.name).toList();
    if (state.status == null) return 'Starting…';
    if (state.paired.isEmpty) return 'No devices yet';
    if (on.isEmpty) return 'Not connected';
    if (on.length == 1) return 'Connected to ${on.first}';
    if (on.length == 2) return 'Connected to ${on[0]} and ${on[1]}';
    return 'Connected to ${on.length} devices';
  }

  @override
  Widget build(BuildContext context) {
    final connected = state.online.isNotEmpty;
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 4),
      child: Container(
        padding: const EdgeInsets.all(16),
        decoration: ShapeDecoration(
          color: CupertinoDynamicColor.resolve(Ic.card, context),
          shape: ContinuousRectangleBorder(borderRadius: BorderRadius.circular(Ic.rSheet * 2)),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(children: [
              DeviceGlyph(platform: Platform.android, online: connected, size: 48),
              const SizedBox(width: 14),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Text(state.status?.device.name ?? 'This phone', style: Ic.title3, overflow: TextOverflow.ellipsis),
                  const SizedBox(height: 2),
                  Row(children: [
                    Dot(color: connected ? Ic.ok : Ic.off),
                    const SizedBox(width: 6),
                    Expanded(
                      child: AnimatedSwitcher(
                        duration: const Duration(milliseconds: 250),
                        child: Text(_summary,
                            key: ValueKey(_summary), style: Ic.subhead.on(context), overflow: TextOverflow.ellipsis),
                      ),
                    ),
                  ]),
                ]),
              ),
            ]),
            AnimatedSize(
              duration: const Duration(milliseconds: 250),
              curve: Curves.easeOutCubic,
              child: state.playingFrom.isEmpty && state.cameraTo == null && state.screenTo == null
                  ? const SizedBox(width: double.infinity)
                  : _Live(state: state),
            ),
            const SizedBox(height: 16),
            Row(children: [
              Expanded(
                child: PillButton(
                  label: 'Send Clipboard',
                  icon: CupertinoIcons.doc_on_clipboard,
                  onPressed: connected ? () => _sendClipboard(context) : null,
                ),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: PillButton(
                  label: 'Send Files',
                  icon: CupertinoIcons.paperplane,
                  tinted: true,
                  onPressed: connected ? () => pickDeviceAndSend(context, state) : null,
                ),
              ),
            ]),
          ],
        ),
      ),
    );
  }

  Future<void> _sendClipboard(BuildContext context) async {
    final sent = await state.sendClipboard();
    state.toast(sent ? 'Clipboard sent' : 'Clipboard is empty');
  }
}

/// "Send Files": straight to the only connected device, or ask which one.
Future<void> pickDeviceAndSend(BuildContext context, AppState state) async {
  final online = state.online;
  if (online.isEmpty) return;
  Device? target = online.length == 1 ? online.first : null;
  target ??= await showCupertinoModalPopup<Device>(
    context: context,
    builder: (ctx) => CupertinoActionSheet(
      title: const Text('Send files to'),
      actions: [
        for (final d in online)
          CupertinoActionSheetAction(onPressed: () => Navigator.of(ctx).pop(d), child: Text(d.name)),
      ],
      cancelButton: CupertinoActionSheetAction(
        isDefaultAction: true,
        onPressed: () => Navigator.of(ctx).pop(),
        child: const Text('Cancel'),
      ),
    ),
  );
  if (target == null) return;
  final err = await state.sendFiles(target.id);
  if (err != null) state.toast("Couldn't send: $err");
}

class _Paired extends StatelessWidget {
  const _Paired({required this.state});
  final AppState state;

  @override
  Widget build(BuildContext context) {
    final paired = state.paired;
    if (paired.isEmpty) return const SizedBox.shrink();
    return CupertinoListSection.insetGrouped(
      header: const _Header('My Devices'),
      children: [
        for (final d in paired)
          CupertinoListTile.notched(
            leading: DeviceGlyph(platform: d.info.platform, laptop: looksLikeLaptop(d), online: d.online),
            title: Text(d.name),
            subtitle: Text(deviceStatus(d)),
            additionalInfo: d.online ? const Dot(color: Ic.ok) : null,
            trailing: const CupertinoListTileChevron(),
            onTap: () => Navigator.of(context).push(CupertinoPageRoute<void>(builder: (_) => DeviceScreen(id: d.id))),
          ),
      ],
    );
  }
}

class _Nearby extends StatelessWidget {
  const _Nearby({required this.state});
  final AppState state;

  @override
  Widget build(BuildContext context) {
    final nearby = state.nearby;
    return CupertinoListSection.insetGrouped(
      header: Row(children: [
        const _Header('Nearby'),
        const SizedBox(width: 8),
        if (state.searching) const CupertinoActivityIndicator(radius: 8),
      ]),
      footer: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 4),
        child: Text(
          state.paired.isEmpty && nearby.isEmpty
              ? 'No other devices yet. Install Intercourse on another device on this Wi-Fi or hotspot, and open it.'
              : 'Devices on this Wi-Fi or hotspot that run Intercourse.',
          style: Ic.footnote.on(context),
        ),
      ),
      children: [
        for (final d in nearby)
          CupertinoListTile.notched(
            leading: DeviceGlyph(platform: d.info.platform, online: true),
            title: Text(d.name),
            subtitle: Text(platformName(d.info.platform)),
            trailing: _SmallButton(label: 'Pair', onPressed: () => _pair(context, d.id, d.name)),
          ),
        CupertinoListTile.notched(
          leading: const _IconTile(icon: CupertinoIcons.plus, color: Ic.off),
          title: Text('Add by IP Address…', style: Ic.body.tint(Ic.accent, context)),
          onTap: () => _addByIp(context),
        ),
      ],
    );
  }

  Future<void> _pair(BuildContext context, String target, String name) async {
    final err = await state.pair(target);
    if (err != null) state.toast("Couldn't pair with $name: $err");
  }

  Future<void> _addByIp(BuildContext context) async {
    final ctl = TextEditingController();
    final addr = await showCupertinoDialog<String>(
      context: context,
      builder: (ctx) => CupertinoAlertDialog(
        title: const Text('Add by IP Address'),
        content: Padding(
          padding: const EdgeInsets.only(top: 10),
          child: Column(children: [
            const Text('Find it in Intercourse on the other device, under Settings.'),
            const SizedBox(height: 10),
            CupertinoTextField(
              controller: ctl,
              autofocus: true,
              placeholder: '192.168.1.20',
              keyboardType: const TextInputType.numberWithOptions(decimal: true),
              onSubmitted: (v) => Navigator.of(ctx).pop(v),
            ),
          ]),
        ),
        actions: [
          CupertinoDialogAction(onPressed: () => Navigator.of(ctx).pop(), child: const Text('Cancel')),
          CupertinoDialogAction(
            isDefaultAction: true,
            onPressed: () => Navigator.of(ctx).pop(ctl.text),
            child: const Text('Pair'),
          ),
        ],
      ),
    );
    ctl.dispose();
    if (addr == null || addr.trim().isEmpty) return;
    if (!context.mounted) return;
    await _pair(context, addr.trim(), addr.trim());
  }
}

class _Transfers extends StatelessWidget {
  const _Transfers({required this.state});
  final AppState state;

  @override
  Widget build(BuildContext context) {
    final list = state.transfers.values.toList().reversed.toList();
    return CupertinoListSection.insetGrouped(
      header: const _Header('Files'),
      children: [
        for (final t in list)
          CupertinoListTile.notched(
            leading: _IconTile(
              icon: t.incoming ? CupertinoIcons.arrow_down : CupertinoIcons.arrow_up,
              color: t.finished && !t.ok ? Ic.warn : Ic.accent,
            ),
            title: Text(_title(t)),
            subtitle: t.finished
                ? Text(t.ok ? (t.incoming ? 'Tap to open' : 'Done') : t.message, maxLines: 1)
                : Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Padding(padding: const EdgeInsets.only(top: 6), child: _Progress(value: t.fraction)),
                      const SizedBox(height: 4),
                      Text(
                        !t.incoming && t.total > 0 && t.done >= t.total
                            ? 'Waiting for ${state.nameOf(t.device)} to finish saving…'
                            : '${sizeText(t.done)} of ${sizeText(t.total)}',
                        maxLines: 1,
                      ),
                    ],
                  ),
            additionalInfo: t.finished ? null : Text('${(t.fraction * 100).floor()}%'),
            trailing: t.finished && t.ok ? const Icon(CupertinoIcons.checkmark_alt, color: Ic.ok) : null,
            onTap: t.finished && t.ok && t.savedTo != null
                ? () => CoreChannel.call<void>('openFile', t.savedTo)
                : null,
          ),
      ],
    );
  }

  String _title(Transfer t) {
    final name = state.nameOf(t.device);
    if (!t.finished) return t.incoming ? 'Receiving from $name' : 'Sending to $name';
    if (!t.ok) return t.incoming ? "Couldn't receive from $name" : "Couldn't send to $name";
    return t.incoming ? 'Received from $name' : 'Sent to $name';
  }
}

class _Progress extends StatelessWidget {
  const _Progress({required this.value});
  final double value;

  @override
  Widget build(BuildContext context) => ClipRRect(
        borderRadius: BorderRadius.circular(2),
        child: SizedBox(
          height: 4,
          child: Stack(children: [
            Container(color: CupertinoDynamicColor.resolve(CupertinoColors.systemFill, context)),
            TweenAnimationBuilder<double>(
              tween: Tween(end: value),
              duration: const Duration(milliseconds: 300),
              curve: Curves.easeOutCubic,
              builder: (context, v, _) => FractionallySizedBox(
                widthFactor: v,
                child: Container(color: CupertinoDynamicColor.resolve(Ic.accent, context)),
              ),
            ),
          ]),
        ),
      );
}

class _Header extends StatelessWidget {
  const _Header(this.text);
  final String text;

  @override
  Widget build(BuildContext context) => Text(text, style: Ic.title3.tint(Ic.label, context));
}

class _IconTile extends StatelessWidget {
  const _IconTile({required this.icon, required this.color});
  final IconData icon;
  final Color color;

  @override
  Widget build(BuildContext context) => Container(
        width: 30,
        height: 30,
        decoration: ShapeDecoration(
          color: CupertinoDynamicColor.resolve(color, context),
          shape: ContinuousRectangleBorder(borderRadius: BorderRadius.circular(13.5)),
        ),
        child: Icon(icon, color: CupertinoColors.white, size: 18),
      );
}

class _SmallButton extends StatelessWidget {
  const _SmallButton({required this.label, required this.onPressed});
  final String label;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    final accent = CupertinoDynamicColor.resolve(Ic.accent, context);
    return CupertinoButton(
      minimumSize: const Size(30, 30),
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 5),
      color: accent.withValues(alpha: 0.14),
      borderRadius: BorderRadius.circular(15),
      onPressed: onPressed,
      child: Text(label, style: Ic.text(15, 20, FontWeight.w600).tint(Ic.accent, context)),
    );
  }
}
