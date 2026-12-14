// REMOTE on Android (Dec 13 2026): a phone has no installer, so the first time the app opens it asks for the firm's
// install code (the same code the PC setup program takes), resolves the firm, registers this phone's REMOTE ID under it
// on the licence server and keeps the firm id in the app's options ("innovate-firm-id"). From then on the Rust licence
// check works exactly as on a PC: the phone shows in the licence dashboard and can be suspended there.
// Only the code, this phone's REMOTE ID and a label ("Phone - <model>") are sent.
import 'dart:async';
import 'dart:convert';

import 'package:device_info_plus/device_info_plus.dart';
import 'package:flutter/material.dart';
import 'package:http/http.dart' as http;

import '../../models/platform_model.dart';

const String kInnovateFirmOption = 'innovate-firm-id';

// new licence host first; the old one only on a network error, timeout or 5xx (a 4xx is a real answer)
const List<String> _hosts = [
  'https://license.innovateworkflow.com',
  'https://license.taquiai.ai',
];

Future<http.Response> _post(String path, Map<String, dynamic> body) async {
  Object? lastError;
  for (final host in _hosts) {
    try {
      final r = await http
          .post(Uri.parse('$host$path'),
              headers: {'Content-Type': 'application/json'},
              body: jsonEncode(body))
          .timeout(const Duration(seconds: 25));
      if (r.statusCode < 500) return r;
      lastError = 'server error ${r.statusCode}';
    } catch (e) {
      lastError = e;
    }
  }
  throw Exception('The licence server could not be reached ($lastError).');
}

String _detail(http.Response r, String fallback) {
  try {
    final d = jsonDecode(r.body)['detail'];
    if (d is String && d.isNotEmpty) return d;
  } catch (_) {}
  return fallback;
}

Future<bool> innovateIsActivated() async {
  final firm = (await bind.mainGetOption(key: kInnovateFirmOption)).trim();
  return firm.isNotEmpty;
}

class InnovateActivatePage extends StatefulWidget {
  final VoidCallback onDone;
  const InnovateActivatePage({Key? key, required this.onDone})
      : super(key: key);

  @override
  State<InnovateActivatePage> createState() => _InnovateActivatePageState();
}

class _InnovateActivatePageState extends State<InnovateActivatePage> {
  final _code = TextEditingController();
  bool _busy = false;
  String? _error;

  Future<String> _label() async {
    try {
      final a = await DeviceInfoPlugin().androidInfo;
      return 'Phone - ${a.manufacturer} ${a.model}'.trim();
    } catch (_) {
      return 'Phone';
    }
  }

  Future<void> _activate() async {
    final code = _code.text.trim().toUpperCase();
    if (code.length < 6) {
      setState(() => _error = 'Type the install code (XXXX-XXXX-XXXX).');
      return;
    }
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final r1 = await _post('/api/remote/resolve', {'code': code});
      String firm = '';
      if (r1.statusCode == 200) {
        firm = (jsonDecode(r1.body)['firm_id'] ?? '').toString();
      }
      if (firm.isEmpty) {
        throw Exception(_detail(r1, 'That install code is wrong or expired.'));
      }
      final id = (await bind.mainGetMyId()).replaceAll(RegExp(r'\D'), '');
      if (id.length < 6) {
        throw Exception(
            'This phone has no REMOTE ID yet. Check the internet connection and try again in a minute.');
      }
      final r2 = await _post('/api/remote/register', {
        'firm_id': firm,
        'passphrase': code,
        'remote_id': id,
        'label': await _label(),
      });
      if (r2.statusCode != 200) {
        throw Exception(_detail(r2, 'The phone could not be registered.'));
      }
      await bind.mainSetOption(key: kInnovateFirmOption, value: firm);
      widget.onDone();
    } catch (e) {
      setState(() => _error = e.toString().replaceFirst('Exception: ', ''));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('REMOTE')),
      body: SafeArea(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(24),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Text('Activate this phone',
                  style: Theme.of(context).textTheme.headlineSmall),
              const SizedBox(height: 12),
              const Text(
                  'Type the install code your office gave you (the same kind of code used to install REMOTE on a PC). You only do this once.'),
              const SizedBox(height: 20),
              TextField(
                controller: _code,
                enabled: !_busy,
                textCapitalization: TextCapitalization.characters,
                autocorrect: false,
                decoration: const InputDecoration(
                    labelText: 'Install code', hintText: 'XXXX-XXXX-XXXX'),
                onSubmitted: (_) => _activate(),
              ),
              if (_error != null) ...[
                const SizedBox(height: 12),
                Text(_error!, style: const TextStyle(color: Colors.red)),
              ],
              const SizedBox(height: 20),
              ElevatedButton(
                onPressed: _busy ? null : _activate,
                child: _busy
                    ? const SizedBox(
                        width: 20,
                        height: 20,
                        child: CircularProgressIndicator(strokeWidth: 2))
                    : const Text('Activate'),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
