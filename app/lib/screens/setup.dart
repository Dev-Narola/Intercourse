import 'package:cupertino_ui/cupertino_ui.dart';

import '../core.dart';
import '../theme.dart';

/// One row of the setup checklist. The Android side decides which rows this
/// phone needs (they depend on the Android version and the brand).
class SetupItem {
  SetupItem(this.id, this.title, this.why, this.done, this.action);
  final String id;
  final String title;
  final String why;
  final bool done;
  final String action;

  static Future<List<SetupItem>> load() async {
    final raw = await CoreChannel.call<List<Object?>>('setupState') ?? const [];
    return [
      for (final r in raw.cast<Map<Object?, Object?>>())
        SetupItem(
          r['id'] as String,
          r['title'] as String,
          r['why'] as String,
          r['done'] as bool? ?? false,
          r['action'] as String? ?? 'Fix',
        ),
    ];
  }
}

class SetupScreen extends StatefulWidget {
  const SetupScreen({super.key, this.firstRun = false});
  final bool firstRun;

  @override
  State<SetupScreen> createState() => _SetupScreenState();
}

class _SetupScreenState extends State<SetupScreen> with WidgetsBindingObserver {
  List<SetupItem> _items = const [];

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _load();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState s) {
    if (s == AppLifecycleState.resumed) _load();
  }

  Future<void> _load() async {
    final items = await SetupItem.load();
    if (mounted) setState(() => _items = items);
  }

  Future<void> _finish() async {
    await CoreChannel.call<void>('setFlag', {'name': 'setup_skipped', 'value': true});
    if (mounted) Navigator.of(context).pop();
  }

  @override
  Widget build(BuildContext context) {
    final done = _items.where((i) => i.done).length;
    final all = _items.isNotEmpty && done == _items.length;
    return CupertinoPageScaffold(
      child: CustomScrollView(
        slivers: [
          CupertinoSliverNavigationBar(
            largeTitle: const Text('Set Up This Phone'),
            border: null,
            previousPageTitle: widget.firstRun ? null : 'Settings',
            automaticallyImplyLeading: !widget.firstRun,
            trailing: widget.firstRun
                ? CupertinoButton(padding: EdgeInsets.zero, onPressed: _finish, child: const Text('Skip'))
                : null,
          ),
          SliverSafeArea(
            top: false,
            sliver: SliverList.list(children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(20, 0, 20, 4),
                child: Text(
                  _items.isEmpty
                      ? ''
                      : all
                          ? 'All set. Intercourse can keep this phone connected.'
                          : '$done of ${_items.length} done. These keep Intercourse working when the screen is off.',
                  style: Ic.subhead.on(context),
                ),
              ),
              CupertinoListSection.insetGrouped(
                children: [
                  for (final i in _items)
                    CupertinoListTile.notched(
                      leadingSize: 28,
                      leading: AnimatedSwitcher(
                        duration: const Duration(milliseconds: 300),
                        transitionBuilder: (c, a) => ScaleTransition(scale: a, child: c),
                        child: Icon(
                          i.done ? CupertinoIcons.checkmark_circle_fill : CupertinoIcons.circle,
                          key: ValueKey(i.done),
                          size: 26,
                          color: CupertinoDynamicColor.resolve(i.done ? Ic.ok : Ic.off, context),
                        ),
                      ),
                      title: Text(i.title),
                      subtitle: Text(i.why, maxLines: 3),
                      trailing: i.done
                          ? null
                          : CupertinoButton(
                              minimumSize: const Size(30, 30),
                              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 5),
                              color: CupertinoDynamicColor.resolve(Ic.accent, context).withValues(alpha: 0.14),
                              borderRadius: BorderRadius.circular(15),
                              onPressed: () async {
                                await CoreChannel.call<void>('fixSetup', i.id);
                                await _load();
                              },
                              child: Text(i.action,
                                  style: Ic.text(15, 20, FontWeight.w600).tint(Ic.accent, context)),
                            ),
                    ),
                ],
              ),
              if (widget.firstRun)
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 8, 16, 24),
                  child: PillButton(label: all ? 'Done' : 'Continue', onPressed: _finish),
                ),
            ]),
          ),
        ],
      ),
    );
  }
}
