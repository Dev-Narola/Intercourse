// Shapes of the JSON the core sends (see core/crates/ic-proto/src/ipc.rs).
// Enums arrive as "Name" (unit) or {"Name": {...}} (with data).

enum Access { off, ask, on }

Access accessFrom(Object? v) => switch (v) {
      'Off' => Access.off,
      'On' => Access.on,
      _ => Access.ask,
    };

String accessJson(Access a) => switch (a) {
      Access.off => 'Off',
      Access.ask => 'Ask',
      Access.on => 'On',
    };

enum Platform { windows, linux, android, other }

Platform platformFrom(Object? v) => switch (v) {
      'Windows' => Platform.windows,
      'Linux' => Platform.linux,
      'Android' => Platform.android,
      _ => Platform.other,
    };

String platformName(Platform p) => switch (p) {
      Platform.windows => 'Windows',
      Platform.linux => 'Linux',
      Platform.android => 'Android',
      Platform.other => 'Device',
    };

class DeviceInfo {
  DeviceInfo(this.id, this.name, this.platform, this.version);
  factory DeviceInfo.from(Map<String, dynamic> j) => DeviceInfo(
        j['id'] as String,
        j['name'] as String,
        platformFrom(j['platform']),
        (j['app_version'] ?? '') as String,
      );
  final String id;
  final String name;
  final Platform platform;
  final String version;
}

class Perms {
  Perms({
    required this.clipboard,
    required this.files,
    required this.control,
    required this.sound,
    required this.camera,
    required this.screen,
  });
  factory Perms.from(Map<String, dynamic> j) => Perms(
        clipboard: j['clipboard'] as bool? ?? true,
        files: accessFrom(j['files']),
        control: j['control'] as bool? ?? true,
        sound: j['sound'] as bool? ?? true,
        camera: accessFrom(j['camera']),
        screen: accessFrom(j['screen']),
      );
  bool clipboard;
  Access files;
  bool control;
  bool sound;
  Access camera;
  Access screen;

  Perms copy() => Perms(
      clipboard: clipboard, files: files, control: control, sound: sound, camera: camera, screen: screen);

  Map<String, dynamic> toJson() => {
        'clipboard': clipboard,
        'files': accessJson(files),
        'control': control,
        'sound': sound,
        'camera': accessJson(camera),
        'screen': accessJson(screen),
      };
}

class LiveState {
  LiveState(this.locked, this.screenOn, this.battery, this.charging, this.headphones);
  factory LiveState.from(Map<String, dynamic> j) => LiveState(
        j['locked'] as bool? ?? false,
        j['screen_on'] as bool? ?? true,
        j['battery'] as int?,
        j['charging'] as bool? ?? false,
        j['headphones'] as bool? ?? false,
      );
  final bool locked;
  final bool screenOn;
  final int? battery;
  final bool charging;
  final bool headphones;
}

class Device {
  Device(this.info, this.paired, this.online, this.addr, this.perms, this.state);
  factory Device.from(Map<String, dynamic> j) => Device(
        DeviceInfo.from(j['info'] as Map<String, dynamic>),
        j['paired'] as bool? ?? false,
        j['online'] as bool? ?? false,
        j['addr'] as String?,
        j['perms'] == null ? null : Perms.from(j['perms'] as Map<String, dynamic>),
        j['state'] == null ? null : LiveState.from(j['state'] as Map<String, dynamic>),
      );
  final DeviceInfo info;
  final bool paired;
  bool online;
  final String? addr;
  final Perms? perms;
  LiveState? state;

  String get id => info.id;
  String get name => info.name;
}

class PairPrompt {
  PairPrompt(this.pairId, this.device, this.code, this.incoming);
  factory PairPrompt.from(Map<String, dynamic> j) => PairPrompt(
        j['pair_id'] as int,
        DeviceInfo.from(j['device'] as Map<String, dynamic>),
        j['code'] as String,
        j['incoming'] as bool? ?? false,
      );
  final int pairId;
  final DeviceInfo device;
  final String code;
  final bool incoming;
}

class FileOffer {
  FileOffer(this.transferId, this.fromId, this.fromName, this.count, this.bytes, this.names);
  factory FileOffer.from(Map<String, dynamic> j) => FileOffer(
        j['transfer_id'] as int,
        j['from_id'] as String,
        j['from_name'] as String,
        j['file_count'] as int,
        j['total_bytes'] as int,
        ((j['names'] as List?) ?? const []).cast<String>(),
      );
  final int transferId;
  final String fromId;
  final String fromName;
  final int count;
  final int bytes;
  final List<String> names;
}

class Status {
  Status(this.device, this.addrs, this.clipboard, this.downloads, this.pendingPairs, this.pendingFiles);
  factory Status.from(Map<String, dynamic> j) => Status(
        DeviceInfo.from(j['device'] as Map<String, dynamic>),
        ((j['addrs'] as List?) ?? const []).cast<String>(),
        j['clipboard'] as bool? ?? true,
        (j['downloads'] ?? '') as String,
        [for (final p in (j['pending_pairs'] as List? ?? const [])) PairPrompt.from(p as Map<String, dynamic>)],
        [for (final f in (j['pending_files'] as List? ?? const [])) FileOffer.from(f as Map<String, dynamic>)],
      );
  final DeviceInfo device;
  final List<String> addrs;
  final bool clipboard;
  final String downloads;
  final List<PairPrompt> pendingPairs;
  final List<FileOffer> pendingFiles;
}

class Transfer {
  Transfer(this.id, this.device, this.incoming);
  final int id;
  final String device;
  final bool incoming;
  int done = 0;
  int total = 0;
  bool finished = false;
  bool ok = false;
  String message = '';
  String? savedTo;

  double get fraction => total <= 0 ? 0 : (done / total).clamp(0, 1).toDouble();
}

String sizeText(int bytes) {
  const units = ['bytes', 'KB', 'MB', 'GB'];
  var v = bytes.toDouble();
  var u = 0;
  while (v >= 1000 && u < units.length - 1) {
    v /= 1000;
    u++;
  }
  if (u == 0) return '$bytes ${bytes == 1 ? 'byte' : 'bytes'}';
  return '${v < 10 ? v.toStringAsFixed(1) : v.toStringAsFixed(0)} ${units[u]}';
}
