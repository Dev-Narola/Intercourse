import 'dart:async';

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';

import 'core.dart';
import 'prompts.dart';
import 'screens/home.dart';
import 'theme.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge);
  final state = AppState();
  runApp(IntercourseApp(state: state));
  unawaited(state.start());
}

/// Gives every screen the one [AppState].
class AppScope extends InheritedNotifier<AppState> {
  const AppScope({super.key, required AppState state, required super.child}) : super(notifier: state);

  static AppState of(BuildContext context) => context.dependOnInheritedWidgetOfExactType<AppScope>()!.notifier!;
  static AppState read(BuildContext context) => context.getInheritedWidgetOfExactType<AppScope>()!.notifier!;
}

final navigatorKey = GlobalKey<NavigatorState>();

class IntercourseApp extends StatelessWidget {
  const IntercourseApp({super.key, required this.state});
  final AppState state;

  @override
  Widget build(BuildContext context) {
    final brightness = MediaQuery.platformBrightnessOf(context);
    return AppScope(
      state: state,
      child: CupertinoApp(
        title: 'Intercourse',
        navigatorKey: navigatorKey,
        debugShowCheckedModeBanner: false,
        theme: Ic.theme(brightness),
        builder: (context, child) => AnnotatedRegion<SystemUiOverlayStyle>(
          value: brightness == Brightness.dark ? SystemUiOverlayStyle.light : SystemUiOverlayStyle.dark,
          child: PromptHost(state: state, navigator: navigatorKey, child: Toasts(state: state, child: child!)),
        ),
        home: const HomeScreen(),
      ),
    );
  }
}

/// Short messages that slide in at the top and fade away.
class Toasts extends StatefulWidget {
  const Toasts({super.key, required this.state, required this.child});
  final AppState state;
  final Widget child;

  @override
  State<Toasts> createState() => _ToastsState();
}

class _ToastsState extends State<Toasts> {
  StreamSubscription<String>? _sub;
  String? _text;
  Timer? _hide;

  @override
  void initState() {
    super.initState();
    _sub = widget.state.toasts.listen((t) {
      setState(() => _text = t);
      _hide?.cancel();
      _hide = Timer(const Duration(milliseconds: 2600), () => mounted ? setState(() => _text = null) : null);
    });
  }

  @override
  void dispose() {
    _sub?.cancel();
    _hide?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final top = MediaQuery.paddingOf(context).top + 8;
    return Stack(
      children: [
        widget.child,
        AnimatedPositioned(
          duration: const Duration(milliseconds: 420),
          curve: _text == null ? Curves.easeInCubic : Curves.easeOutBack,
          top: _text == null ? -80 : top,
          left: 24,
          right: 24,
          child: IgnorePointer(
            child: AnimatedOpacity(
              duration: const Duration(milliseconds: 250),
              opacity: _text == null ? 0 : 1,
              child: Center(child: _Hud(text: _text ?? '')),
            ),
          ),
        ),
      ],
    );
  }
}

class _Hud extends StatelessWidget {
  const _Hud({required this.text});
  final String text;

  @override
  Widget build(BuildContext context) {
    final dark = CupertinoTheme.brightnessOf(context) == Brightness.dark;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 12),
      decoration: ShapeDecoration(
        color: dark ? const Color(0xF22C2C2E) : const Color(0xF2FFFFFF),
        shape: ContinuousRectangleBorder(borderRadius: BorderRadius.circular(Ic.rHud * 2)),
        shadows: const [BoxShadow(color: Color(0x26000000), blurRadius: 24, offset: Offset(0, 8))],
      ),
      child: Text(text, style: Ic.subhead.copyWith(color: CupertinoDynamicColor.resolve(Ic.label, context))),
    );
  }
}
