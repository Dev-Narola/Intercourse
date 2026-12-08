import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import 'models.dart';

/// Talks to the Android side: the core runs in a foreground service, the UI
/// only asks it questions and listens to its events.
class CoreChannel {
  static const _methods = MethodChannel('intercourse/core');
  static const _events = EventChannel('intercourse/events');

  /// Sends an `IpcRequest` (JSON-able) and returns the decoded `IpcReply`.
  /// Throws [CoreError] when the core answers with an error.
  static Future<Object?> request(Object req) async {
    final raw = await _methods.invokeMethod<String>('request', jsonEncode(req));
    final reply = jsonDecode(raw ?? '"Ok"');
    if (reply is Map && reply.containsKey('Error')) {
      throw CoreError(reply['Error'] as String);
    }
    return reply;
  }

  static Future<T?> call<T>(String method, [Object? args]) => _methods.invokeMethod<T>(method, args);

  static Stream<Map<String, dynamic>> events() => _events
      .receiveBroadcastStream()
      .map((e) => jsonDecode(e as String) as Map<String, dynamic>);
}

class CoreError implements Exception {
  CoreError(this.message);
  final String message;
  @override
  String toString() => message;
}

/// What the screens show. One instance for the app's lifetime.
class AppState extends ChangeNotifier {
  Status? status;
  List<Device> devices = [];
  final transfers = <int, Transfer>{};
  final pairPrompts = <int, PairPrompt>{};
  final fileOffers = <int, FileOffer>{};
  bool searching = false;
  String? problem;

  /// Devices whose sound plays on this phone now.
  List<String> playingFrom = const [];

  /// The device that sees this phone's camera now, if any, and whether it hears the mic.
  String? cameraTo;
  bool cameraMic = false;

  /// The device this phone's screen is shared with now, if any.
  String? screenTo;

  /// Short messages for a toast ("Paired with Desktop").
  final _toasts = StreamController<String>.broadcast();
  Stream<String> get toasts => _toasts.stream;

  /// Fires when a pairing or file prompt appears or goes away.
  final _prompts = StreamController<void>.broadcast();
  Stream<void> get promptsChanged => _prompts.stream;

  StreamSubscription<Map<String, dynamic>>? _sub;
  Timer? _searchTimer;

  List<Device> get paired => devices.where((d) => d.paired).toList()
    ..sort((a, b) => (b.online ? 1 : 0) - (a.online ? 1 : 0));
  List<Device> get nearby => devices.where((d) => !d.paired).toList();
  List<Device> get online => devices.where((d) => d.paired && d.online).toList();

  Device? device(String id) {
    for (final d in devices) {
      if (d.id == id) return d;
    }
    return null;
  }

  String nameOf(String id) => device(id)?.name ?? 'device';

  Future<void> start() async {
    _sub = CoreChannel.events().listen(_onEvent, onError: (Object e) {
      problem = 'Intercourse stopped: $e';
      notifyListeners();
    });
    await refresh();
    unawaited(discover());
  }

  Future<void> refresh() async {
    try {
      final s = await CoreChannel.request('Status') as Map<String, dynamic>;
      status = Status.from(s['Status'] as Map<String, dynamic>);
      final d = await CoreChannel.request('Devices') as Map<String, dynamic>;
      devices = [for (final v in d['Devices'] as List) Device.from(v as Map<String, dynamic>)];
      for (final p in status!.pendingPairs) {
        pairPrompts[p.pairId] = p;
      }
      for (final f in status!.pendingFiles) {
        fileOffers[f.transferId] = f;
      }
      if (status!.pendingPairs.isNotEmpty || status!.pendingFiles.isNotEmpty) _prompts.add(null);
      final sound = await CoreChannel.request('SoundStatus') as Map<String, dynamic>;
      _setSound(sound['Sound'] as Map<String, dynamic>);
      final cam = await CoreChannel.call<Map<Object?, Object?>>('cameraState');
      cameraTo = cam?['device'] as String?;
      cameraMic = cam?['mic'] == true;
      final screen = await CoreChannel.call<Map<Object?, Object?>>('screenState');
      screenTo = screen?['device'] as String?;
      problem = null;
    } catch (e) {
      problem = e is PlatformException ? (e.message ?? e.code) : e.toString();
    }
    notifyListeners();
  }

  /// Looks for devices for a minute (the core does the actual work).
  Future<void> discover() async {
    searching = true;
    notifyListeners();
    _searchTimer?.cancel();
    _searchTimer = Timer(const Duration(seconds: 60), () {
      searching = false;
      notifyListeners();
    });
    try {
      await CoreChannel.request('Discover');
    } catch (_) {}
  }

  Future<String?> _try(Future<Object?> Function() f) async {
    try {
      await f();
      return null;
    } on CoreError catch (e) {
      return e.message;
    } on PlatformException catch (e) {
      return e.message ?? e.code;
    }
  }

  Future<String?> pair(String target) => _try(() => CoreChannel.request({
        'Pair': {'target': target}
      }));

  Future<void> answerPair(int pairId, bool accept) async {
    pairPrompts.remove(pairId);
    _prompts.add(null);
    await _try(() => CoreChannel.request({
          'PairDecision': {'pair_id': pairId, 'accept': accept}
        }));
  }

  Future<void> answerFiles(int transferId, bool accept) async {
    fileOffers.remove(transferId);
    _prompts.add(null);
    await _try(() => CoreChannel.request({
          'FileDecision': {'transfer_id': transferId, 'accept': accept}
        }));
  }

  Future<String?> unpair(String id) async {
    final err = await _try(() => CoreChannel.request({
          'Unpair': {'device': id}
        }));
    await refresh();
    return err;
  }

  Future<String?> rename(String name) async {
    final err = await _try(() => CoreChannel.request({
          'Rename': {'name': name}
        }));
    await refresh();
    return err;
  }

  Future<String?> setPerms(String id, Perms perms) async {
    final err = await _try(() => CoreChannel.request({
          'SetPermissions': {'device': id, 'perms': perms.toJson()}
        }));
    await refresh();
    return err;
  }

  Future<String?> setClipboardSync(bool on) async {
    final err = await _try(() => CoreChannel.request({
          'SetClipboardSync': {'on': on}
        }));
    await refresh();
    return err;
  }

  /// Asks a PC to play its sound on this phone, or to stop.
  Future<String?> wantSound(String id, bool on) => _try(() => CoreChannel.request({
        'WantSound': {'device': id, 'on': on}
      }));

  void _setSound(Map<String, dynamic> v) {
    playingFrom = [for (final id in v['playing_from'] as List? ?? const []) id as String];
  }

  /// Turns off the camera (and mic) a PC is using.
  Future<void> stopCamera() async {
    cameraTo = null;
    notifyListeners();
    await CoreChannel.call<void>('stopCamera');
  }

  Future<void> _refreshCamera() async {
    final cam = await CoreChannel.call<Map<Object?, Object?>>('cameraState');
    cameraTo = cam?['device'] as String?;
    cameraMic = cam?['mic'] == true;
    notifyListeners();
  }

  /// Stops sharing this phone's screen.
  Future<void> stopScreen() async {
    screenTo = null;
    notifyListeners();
    await CoreChannel.call<void>('stopScreen');
  }

  /// Shows a PC's screen on this phone, full screen. It asks the PC first.
  Future<String?> viewScreen(String id) => _try(() => CoreChannel.call<Object?>('viewScreen', id));

  /// Opens the system file picker, then sends what the user chose.
  Future<String?> sendFiles(String deviceId) => _try(() => CoreChannel.call<String>('sendFiles', deviceId));

  /// Sends what's on this phone's clipboard now. Returns false if it was empty.
  Future<bool> sendClipboard() async => await CoreChannel.call<bool>('sendClipboard') ?? false;

  void toast(String text) => _toasts.add(text);

  void _onEvent(Map<String, dynamic> e) {
    final node = e['node'];
    if (node is! Map<String, dynamic>) return;
    final name = node.keys.first;
    final v = node[name];
    switch (name) {
      case 'DeviceFound':
        final d = Device.from(v as Map<String, dynamic>);
        final i = devices.indexWhere((x) => x.id == d.id);
        if (i < 0) {
          devices = [...devices, d];
        } else if (!devices[i].paired) {
          devices[i] = d;
        }
      case 'DeviceLost':
        devices = devices.where((d) => d.paired || d.id != v['id']).toList();
      case 'DeviceOnline' || 'DeviceOffline' || 'Unpaired':
        unawaited(refresh());
      case 'DeviceState':
        device(v['id'] as String)?.state = LiveState.from(v['state'] as Map<String, dynamic>);
      case 'PairPrompt':
        final p = PairPrompt.from(v as Map<String, dynamic>);
        pairPrompts[p.pairId] = p;
        _prompts.add(null);
      case 'PairFinished':
        pairPrompts.remove(v['pair_id']);
        _prompts.add(null);
        final dev = v['device'] as Map<String, dynamic>?;
        if (v['ok'] == true) {
          toast('Paired with ${dev?['name'] ?? 'the device'}');
        } else {
          final msg = v['message'] as String? ?? '';
          toast(msg.isEmpty ? "Pairing didn't finish" : "Pairing didn't finish: $msg");
        }
        unawaited(refresh());
      case 'FileOffer':
        final f = FileOffer.from(v as Map<String, dynamic>);
        fileOffers[f.transferId] = f;
        _prompts.add(null);
      case 'TransferProgress':
        final id = v['transfer_id'] as int;
        final t = transfers.putIfAbsent(id, () => Transfer(id, v['device'] as String, v['incoming'] as bool));
        t.done = v['done_bytes'] as int;
        t.total = v['total_bytes'] as int;
      case 'TransferFinished':
        final id = v['transfer_id'] as int;
        final t = transfers.putIfAbsent(id, () => Transfer(id, v['device'] as String, v['incoming'] as bool));
        t.finished = true;
        t.ok = v['ok'] as bool;
        t.message = v['message'] as String? ?? '';
        t.savedTo = v['saved_to'] as String?;
        if (fileOffers.remove(id) != null) _prompts.add(null);
        _trimTransfers();
      case 'Sound':
        _setSound(v as Map<String, dynamic>);
      case 'Camera':
        if (v['sending'] == true) {
          if (v['live'] == true) {
            cameraTo = v['device'] as String;
            unawaited(_refreshCamera()); // for the mic
          } else if (cameraTo == v['device']) {
            cameraTo = null;
          }
        }
      case 'Screen':
        if (v['sending'] == true) {
          if (v['live'] == true) {
            screenTo = v['device'] as String;
          } else if (screenTo == v['device']) {
            screenTo = null;
          }
        }
      case 'ClipReceived':
        break;
    }
    notifyListeners();
  }

  void _trimTransfers() {
    final done = transfers.values.where((t) => t.finished).toList();
    if (done.length > 5) {
      for (final t in done.take(done.length - 5)) {
        transfers.remove(t.id);
      }
    }
  }

  @override
  void dispose() {
    _sub?.cancel();
    _searchTimer?.cancel();
    _toasts.close();
    _prompts.close();
    super.dispose();
  }
}
