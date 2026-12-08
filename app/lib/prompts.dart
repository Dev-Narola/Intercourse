import 'dart:async';

import 'package:cupertino_ui/cupertino_ui.dart';

import 'core.dart';
import 'models.dart';
import 'theme.dart';

/// Shows "Pair with …?" and "… wants to send files" dialogs while they are
/// pending, and closes them when they are answered elsewhere (for example from
/// the notification, or on the other device).
class PromptHost extends StatefulWidget {
  const PromptHost({super.key, required this.state, required this.navigator, required this.child});
  final AppState state;
  final GlobalKey<NavigatorState> navigator;
  final Widget child;

  @override
  State<PromptHost> createState() => _PromptHostState();
}

class _PromptHostState extends State<PromptHost> {
  StreamSubscription<void>? _sub;
  final _pairRoutes = <int, Route<void>>{};
  final _fileRoutes = <int, Route<void>>{};

  @override
  void initState() {
    super.initState();
    _sub = widget.state.promptsChanged.listen((_) => _sync());
    WidgetsBinding.instance.addPostFrameCallback((_) => _sync());
  }

  @override
  void dispose() {
    _sub?.cancel();
    super.dispose();
  }

  void _sync() {
    final nav = widget.navigator.currentState;
    if (nav == null) return;
    final s = widget.state;
    _close(nav, _pairRoutes, s.pairPrompts.keys.toSet());
    _close(nav, _fileRoutes, s.fileOffers.keys.toSet());
    for (final p in s.pairPrompts.values) {
      if (_pairRoutes.containsKey(p.pairId)) continue;
      final route = CupertinoDialogRoute<void>(
        context: nav.context,
        barrierDismissible: false,
        builder: (_) => _PairDialog(prompt: p, state: s),
      );
      _pairRoutes[p.pairId] = route;
      nav.push(route).whenComplete(() => _pairRoutes.remove(p.pairId));
    }
    for (final f in s.fileOffers.values) {
      if (_fileRoutes.containsKey(f.transferId)) continue;
      final route = CupertinoDialogRoute<void>(
        context: nav.context,
        barrierDismissible: false,
        builder: (_) => _FilesDialog(offer: f, state: s),
      );
      _fileRoutes[f.transferId] = route;
      nav.push(route).whenComplete(() => _fileRoutes.remove(f.transferId));
    }
  }

  void _close(NavigatorState nav, Map<int, Route<void>> routes, Set<int> keep) {
    for (final id in routes.keys.toList()) {
      if (keep.contains(id)) continue;
      final r = routes.remove(id)!;
      if (r.isActive) nav.removeRoute(r);
    }
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

class _PairDialog extends StatelessWidget {
  const _PairDialog({required this.prompt, required this.state});
  final PairPrompt prompt;
  final AppState state;

  @override
  Widget build(BuildContext context) {
    final name = prompt.device.name;
    return CupertinoAlertDialog(
      title: Text('Pair with $name?', style: Ic.headline),
      content: Padding(
        padding: const EdgeInsets.only(top: 6),
        child: Column(
          children: [
            Text('Check that $name shows the same code.', style: Ic.text(13, 18, FontWeight.w400)),
            const SizedBox(height: 14),
            Text(prompt.code, style: Ic.code),
            const SizedBox(height: 4),
          ],
        ),
      ),
      actions: [
        CupertinoDialogAction(
          onPressed: () {
            Navigator.of(context).pop();
            state.answerPair(prompt.pairId, false);
          },
          child: const Text('Cancel'),
        ),
        CupertinoDialogAction(
          isDefaultAction: true,
          onPressed: () {
            Navigator.of(context).pop();
            state.answerPair(prompt.pairId, true);
          },
          child: const Text('Pair'),
        ),
      ],
    );
  }
}

class _FilesDialog extends StatelessWidget {
  const _FilesDialog({required this.offer, required this.state});
  final FileOffer offer;
  final AppState state;

  @override
  Widget build(BuildContext context) {
    final what = offer.count == 1 ? (offer.names.isEmpty ? 'a file' : offer.names.first) : '${offer.count} files';
    final more = offer.count > 1 && offer.names.isNotEmpty
        ? '${offer.names.take(3).join(', ')}${offer.count > 3 ? ', …' : ''}\n'
        : '';
    return CupertinoAlertDialog(
      title: Text('${offer.fromName} wants to send $what', style: Ic.headline),
      content: Padding(
        padding: const EdgeInsets.only(top: 6),
        child: Text('$more${sizeText(offer.bytes)}', style: Ic.text(13, 18, FontWeight.w400)),
      ),
      actions: [
        CupertinoDialogAction(
          onPressed: () {
            Navigator.of(context).pop();
            state.answerFiles(offer.transferId, false);
          },
          child: const Text('Decline'),
        ),
        CupertinoDialogAction(
          isDefaultAction: true,
          onPressed: () {
            Navigator.of(context).pop();
            state.answerFiles(offer.transferId, true);
          },
          child: const Text('Accept'),
        ),
      ],
    );
  }
}
