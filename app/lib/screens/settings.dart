import 'package:cupertino_ui/cupertino_ui.dart';

import '../core.dart';
import '../main.dart';
import '../theme.dart';
import 'setup.dart';

class SettingsScreen extends StatefulWidget {
  const SettingsScreen({super.key});

  @override
  State<SettingsScreen> createState() => _SettingsScreenState();
}

class _SettingsScreenState extends State<SettingsScreen> {
  String _version = '';

  @override
  void initState() {
    super.initState();
    CoreChannel.call<String>('appVersion').then((v) {
      if (mounted) setState(() => _version = v ?? '');
    });
  }

  @override
  Widget build(BuildContext context) {
    final s = AppScope.of(context);
    final st = s.status;
    return CupertinoPageScaffold(
      child: CustomScrollView(
        slivers: [
          const CupertinoSliverNavigationBar(largeTitle: Text('Settings'), previousPageTitle: 'Intercourse', border: null),
          SliverSafeArea(
            top: false,
            sliver: SliverList.list(children: [
              CupertinoListSection.insetGrouped(
                header: Text('This Phone', style: Ic.footnote.on(context)),
                footer: st == null || st.addrs.isEmpty
                    ? null
                    : Text(
                        'To add this phone by IP address on another device, use ${st.addrs.join(' or ')}.',
                        style: Ic.footnote.on(context),
                      ),
                children: [
                  CupertinoListTile.notched(
                    title: const Text('Name'),
                    additionalInfo: Text(st?.device.name ?? ''),
                    trailing: const CupertinoListTileChevron(),
                    onTap: st == null ? null : () => _rename(context, s, st.device.name),
                  ),
                ],
              ),
              CupertinoListSection.insetGrouped(
                header: Text('Clipboard', style: Ic.footnote.on(context)),
                footer: Text(
                  'Text copied on your computers appears here. Android only lets apps read the clipboard while '
                  'they are open, so to send text from this phone tap Send Clipboard, use the Quick Settings tile, '
                  'or share text to Intercourse.',
                  style: Ic.footnote.on(context),
                ),
                children: [
                  CupertinoListTile.notched(
                    title: const Text('Share Clipboard'),
                    trailing: CupertinoSwitch(
                      value: st?.clipboard ?? true,
                      activeTrackColor: Ic.ok,
                      onChanged: st == null ? null : (v) => s.setClipboardSync(v),
                    ),
                  ),
                ],
              ),
              CupertinoListSection.insetGrouped(
                header: Text('Files', style: Ic.footnote.on(context)),
                children: [
                  CupertinoListTile.notched(
                    title: const Text('Received Files'),
                    subtitle: Text(st?.downloads ?? '', maxLines: 2),
                    trailing: const CupertinoListTileChevron(),
                    onTap: () => CoreChannel.call<void>('openDownloads'),
                  ),
                ],
              ),
              CupertinoListSection.insetGrouped(
                children: [
                  CupertinoListTile.notched(
                    title: const Text('Background & Permissions'),
                    trailing: const CupertinoListTileChevron(),
                    onTap: () => Navigator.of(context).push(CupertinoPageRoute<void>(builder: (_) => const SetupScreen())),
                  ),
                ],
              ),
              CupertinoListSection.insetGrouped(
                header: Text('About', style: Ic.footnote.on(context)),
                children: [
                  CupertinoListTile.notched(title: const Text('Version'), additionalInfo: Text(_version)),
                  CupertinoListTile.notched(
                    title: const Text('Share Log'),
                    trailing: const CupertinoListTileChevron(),
                    onTap: () => CoreChannel.call<void>('shareLog'),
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

  Future<void> _rename(BuildContext context, AppState s, String current) async {
    final ctl = TextEditingController(text: current);
    final name = await showCupertinoDialog<String>(
      context: context,
      builder: (ctx) => CupertinoAlertDialog(
        title: const Text('Name This Phone'),
        content: Padding(
          padding: const EdgeInsets.only(top: 10),
          child: Column(children: [
            const Text('Your other devices show this name.'),
            const SizedBox(height: 10),
            CupertinoTextField(
              controller: ctl,
              autofocus: true,
              textCapitalization: TextCapitalization.words,
              clearButtonMode: OverlayVisibilityMode.editing,
              onSubmitted: (v) => Navigator.of(ctx).pop(v),
            ),
          ]),
        ),
        actions: [
          CupertinoDialogAction(onPressed: () => Navigator.of(ctx).pop(), child: const Text('Cancel')),
          CupertinoDialogAction(
            isDefaultAction: true,
            onPressed: () => Navigator.of(ctx).pop(ctl.text),
            child: const Text('Save'),
          ),
        ],
      ),
    );
    ctl.dispose();
    final n = name?.trim() ?? '';
    if (n.isEmpty || n == current) return;
    final err = await s.rename(n);
    if (err != null) s.toast("Couldn't rename: $err");
  }
}
