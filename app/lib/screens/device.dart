import 'package:cupertino_ui/cupertino_ui.dart';

import '../core.dart';
import '../main.dart';
import '../models.dart';
import '../theme.dart';

/// One paired device: what you can do with it and what it may do here.
class DeviceScreen extends StatelessWidget {
  const DeviceScreen({super.key, required this.id});
  final String id;

  @override
  Widget build(BuildContext context) {
    final s = AppScope.of(context);
    final d = s.device(id);
    if (d == null || !d.paired) {
      return const CupertinoPageScaffold(
        navigationBar: CupertinoNavigationBar(),
        child: Center(child: Text('This device was removed.')),
      );
    }
    final perms = d.perms ?? Perms.from(const {});
    return CupertinoPageScaffold(
      child: CustomScrollView(
        slivers: [
          CupertinoSliverNavigationBar(largeTitle: Text(d.name), previousPageTitle: 'Intercourse', border: null),
          SliverSafeArea(
            top: false,
            sliver: SliverList.list(children: [
              _Header(device: d),
              CupertinoListSection.insetGrouped(
                children: [
                  CupertinoListTile.notched(
                    leading: const _Tile(icon: CupertinoIcons.paperplane_fill, color: Ic.accent),
                    title: const Text('Send Files'),
                    trailing: const CupertinoListTileChevron(),
                    onTap: d.online ? () => _send(context, s, d) : null,
                  ),
                  CupertinoListTile.notched(
                    leading: const _Tile(icon: CupertinoIcons.doc_on_clipboard_fill, color: Ic.accent),
                    title: const Text('Send Clipboard'),
                    onTap: d.online
                        ? () async => s.toast(await s.sendClipboard() ? 'Clipboard sent' : 'Clipboard is empty')
                        : null,
                  ),
                  if (d.info.platform == Platform.windows || d.info.platform == Platform.linux)
                    CupertinoListTile.notched(
                      leading: const _Tile(icon: CupertinoIcons.rectangle_on_rectangle, color: Ic.accent),
                      title: const Text('View Screen'),
                      trailing: const CupertinoListTileChevron(),
                      onTap: d.online ? () => _viewScreen(s, d) : null,
                    ),
                ],
              ),
              if (d.info.platform == Platform.windows)
                CupertinoListSection.insetGrouped(
                  footer: Text(
                    perms.sound
                        ? '${d.name} mutes its speakers while its sound plays here. '
                            'It can also move its sound here by itself when you connect earbuds to this phone.'
                        : 'Turn on "Play sound here" below first.',
                    style: Ic.footnote.on(context),
                  ),
                  children: [
                    CupertinoListTile.notched(
                      leading: const _Tile(icon: CupertinoIcons.headphones, color: Ic.warn),
                      title: Text("Play ${d.name}'s Sound Here"),
                      trailing: CupertinoSwitch(
                        value: s.playingFrom.contains(d.id),
                        activeTrackColor: Ic.ok,
                        onChanged: d.online && perms.sound ? (v) => _wantSound(s, d, v) : null,
                      ),
                    ),
                  ],
                ),
              CupertinoListSection.insetGrouped(
                header: Text('Allow ${d.name} to', style: Ic.footnote.on(context)),
                footer: Text(
                  'These apply on this phone only. ${d.name} has its own settings for this phone.',
                  style: Ic.footnote.on(context),
                ),
                children: [
                  _Switch(
                    icon: CupertinoIcons.doc_on_clipboard,
                    label: 'Share clipboard',
                    value: perms.clipboard,
                    onChanged: (v) => _set(context, s, d, perms.copy()..clipboard = v),
                  ),
                  _Choice(
                    icon: CupertinoIcons.folder,
                    label: 'Send files',
                    value: perms.files,
                    onChanged: (v) => _set(context, s, d, perms.copy()..files = v),
                  ),
                  _Switch(
                    icon: CupertinoIcons.cursor_rays,
                    label: 'Use mouse & keyboard here',
                    value: perms.control,
                    onChanged: (v) => _set(context, s, d, perms.copy()..control = v),
                  ),
                  _Switch(
                    icon: CupertinoIcons.headphones,
                    label: 'Play sound here',
                    value: perms.sound,
                    onChanged: (v) => _set(context, s, d, perms.copy()..sound = v),
                  ),
                  _Choice(
                    icon: CupertinoIcons.camera,
                    label: 'Use camera & mic',
                    value: perms.camera,
                    onChanged: (v) => _set(context, s, d, perms.copy()..camera = v),
                  ),
                  _Choice(
                    icon: CupertinoIcons.rectangle_on_rectangle,
                    label: 'See this screen',
                    value: perms.screen,
                    onChanged: (v) => _set(context, s, d, perms.copy()..screen = v),
                  ),
                ],
              ),
              CupertinoListSection.insetGrouped(
                children: [
                  CupertinoListTile.notched(
                    title: Center(
                      child: Text('Remove This Device', style: Ic.body.tint(Ic.live, context)),
                    ),
                    onTap: () => _remove(context, s, d),
                  ),
                ],
              ),
              const SizedBox(height: 24),
            ]),
          ),
        ],
      ),
    );
  }

  Future<void> _send(BuildContext context, AppState s, Device d) async {
    final err = await s.sendFiles(d.id);
    if (err != null) s.toast("Couldn't send: $err");
  }

  Future<void> _viewScreen(AppState s, Device d) async {
    final err = await s.viewScreen(d.id);
    if (err != null) s.toast("Couldn't open ${d.name}'s screen: $err");
  }

  Future<void> _wantSound(AppState s, Device d, bool on) async {
    final err = await s.wantSound(d.id, on);
    if (err != null) {
      s.toast("Couldn't reach ${d.name}: $err");
    } else if (on) {
      s.toast('Asked ${d.name} for its sound');
    }
  }

  Future<void> _set(BuildContext context, AppState s, Device d, Perms p) async {
    final err = await s.setPerms(d.id, p);
    if (err != null) s.toast("Couldn't save: $err");
  }

  Future<void> _remove(BuildContext context, AppState s, Device d) async {
    final yes = await showCupertinoModalPopup<bool>(
      context: context,
      builder: (ctx) => CupertinoActionSheet(
        title: Text('Remove ${d.name}?'),
        message: Text('${d.name} will need to pair with this phone again.'),
        actions: [
          CupertinoActionSheetAction(
            isDestructiveAction: true,
            onPressed: () => Navigator.of(ctx).pop(true),
            child: const Text('Remove Device'),
          ),
        ],
        cancelButton: CupertinoActionSheetAction(
          isDefaultAction: true,
          onPressed: () => Navigator.of(ctx).pop(false),
          child: const Text('Cancel'),
        ),
      ),
    );
    if (yes != true || !context.mounted) return;
    final nav = Navigator.of(context);
    final err = await s.unpair(d.id);
    if (err != null) {
      s.toast("Couldn't remove: $err");
    } else {
      s.toast('Removed ${d.name}');
      nav.pop();
    }
  }
}

class _Header extends StatelessWidget {
  const _Header({required this.device});
  final Device device;

  @override
  Widget build(BuildContext context) {
    final d = device;
    final info = [
      platformName(d.info.platform),
      if (d.info.version.isNotEmpty) 'Intercourse ${d.info.version}',
    ].join(' · ');
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 4, 16, 0),
      child: Row(children: [
        DeviceGlyph(platform: d.info.platform, laptop: looksLikeLaptop(d), online: d.online, size: 56),
        const SizedBox(width: 14),
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Row(children: [
              Dot(color: d.online ? Ic.ok : Ic.off),
              const SizedBox(width: 6),
              Expanded(child: Text(deviceStatus(d), style: Ic.headline)),
            ]),
            const SizedBox(height: 2),
            Text(info, style: Ic.subhead.on(context)),
          ]),
        ),
      ]),
    );
  }
}

class _Tile extends StatelessWidget {
  const _Tile({required this.icon, required this.color});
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
        child: Icon(icon, color: CupertinoColors.white, size: 17),
      );
}

class _Switch extends StatelessWidget {
  const _Switch({required this.icon, required this.label, required this.value, required this.onChanged});
  final IconData icon;
  final String label;
  final bool value;
  final ValueChanged<bool> onChanged;

  @override
  Widget build(BuildContext context) => CupertinoListTile.notched(
        leading: Icon(icon, color: CupertinoDynamicColor.resolve(Ic.accent, context)),
        title: Text(label),
        trailing: CupertinoSwitch(value: value, activeTrackColor: Ic.ok, onChanged: onChanged),
      );
}

/// Never / Ask / Always, picked from an action sheet.
class _Choice extends StatelessWidget {
  const _Choice({required this.icon, required this.label, required this.value, required this.onChanged});
  final IconData icon;
  final String label;
  final Access value;
  final ValueChanged<Access> onChanged;

  static String text(Access a) => switch (a) {
        Access.off => 'Never',
        Access.ask => 'Ask',
        Access.on => 'Always',
      };

  @override
  Widget build(BuildContext context) => CupertinoListTile.notched(
        leading: Icon(icon, color: CupertinoDynamicColor.resolve(Ic.accent, context)),
        title: Text(label),
        additionalInfo: Text(text(value)),
        trailing: const CupertinoListTileChevron(),
        onTap: () async {
          final picked = await showCupertinoModalPopup<Access>(
            context: context,
            builder: (ctx) => CupertinoActionSheet(
              title: Text(label),
              actions: [
                for (final a in Access.values.reversed)
                  CupertinoActionSheetAction(
                    isDefaultAction: a == value,
                    onPressed: () => Navigator.of(ctx).pop(a),
                    child: Text(text(a)),
                  ),
              ],
              cancelButton: CupertinoActionSheetAction(
                onPressed: () => Navigator.of(ctx).pop(),
                child: const Text('Cancel'),
              ),
            ),
          );
          if (picked != null && picked != value) onChanged(picked);
        },
      );
}
