import 'package:flutter_test/flutter_test.dart';
import 'package:intercourse/models.dart';

void main() {
  test('parses a device view as the core sends it', () {
    final d = Device.from({
      'info': {'id': 'ab12', 'name': 'Desktop', 'platform': 'Windows', 'app_version': '0.1.0'},
      'paired': true,
      'online': true,
      'addr': '192.168.1.2:47801',
      'perms': {
        'clipboard': true,
        'files': 'Ask',
        'control': false,
        'sound': true,
        'camera': 'Off',
        'screen': 'On',
      },
      'state': {'locked': false, 'screen_on': true, 'battery': 64, 'charging': true, 'headphones': false},
    });
    expect(d.name, 'Desktop');
    expect(d.info.platform, Platform.windows);
    expect(d.perms!.files, Access.ask);
    expect(d.perms!.camera, Access.off);
    expect(d.state!.battery, 64);
    expect(d.perms!.toJson()['screen'], 'On');
  });

  test('parses status with pending prompts', () {
    final s = Status.from({
      'device': {'id': 'cd', 'name': 'Phone', 'platform': 'Android', 'app_version': '0.1.0'},
      'port': 47801,
      'addrs': ['192.168.1.5'],
      'data_dir': '/data',
      'paired': 1,
      'online': 0,
      'pending_pairs': [
        {
          'pair_id': 4821,
          'device': {'id': 'ab', 'name': 'Laptop', 'platform': 'Linux', 'app_version': '0.1.0'},
          'code': '123 456',
          'incoming': true,
        }
      ],
      'clipboard': true,
      'pending_files': [],
      'downloads': '/storage/emulated/0/Download/Intercourse',
    });
    expect(s.pendingPairs.single.code, '123 456');
    expect(s.pendingPairs.single.device.platform, Platform.linux);
  });

  test('sizes read naturally', () {
    expect(sizeText(1), '1 byte');
    expect(sizeText(999), '999 bytes');
    expect(sizeText(1500), '1.5 KB');
    expect(sizeText(12000000), '12 MB');
  });
}
