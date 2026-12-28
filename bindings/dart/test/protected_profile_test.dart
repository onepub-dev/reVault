import 'dart:io';
import 'dart:typed_data';

import 'package:revault_api/revault_api.dart';
import 'package:test/test.dart';

void main() {
  test('desktop approval operation numbers match the native ABI', () {
    expect(ProfileOperation.desktopApproval.index, 5);
    expect(ProfileOperation.desktopApprovalWithLabel.index, 6);
  });

  test(
    'protected credentials persist and readers cannot mutate files',
    () async {
      final runtime = await Revault.load();
      final root = Directory.systemTemp.createTempSync('revault-profile-');
      addTearDown(() => root.deleteSync(recursive: true));
      final vaultPhrase = SecretString.fromString('temporary vault credential');
      final phrase = SecretString.fromString('separate profile credential');
      addTearDown(vaultPhrase.close);
      addTearDown(phrase.close);
      final vault = Vault.openOrCreate(
        pathTo: root.path,
        passphrase: vaultPhrase,
      );
      addTearDown(vault.close);
      final owner = runtime.generateProfileSigningKeyPair();
      addTearDown(owner.dispose);
      for (final op in [
        ProfileOperation.createKeyPair,
        ProfileOperation.createPassword,
      ]) {
        final path = '${root.path}/${op.name}.lbox';
        final signer = op == ProfileOperation.createPassword ? owner : null;
        final created = vault.unlockProfile(op.name, phrase, operation: op);
        expect(
          () => vault.unlockProfile(
            op.name,
            phrase,
            operation: ProfileOperation.desktopApprovalWithLabel,
          ),
          throwsA(isA<RevaultException>()),
        );
        final box = created.createLockbox(path, signer: signer);
        created.close();
        created.close();
        try {
          box.addFile('/payload', Uint8List.fromList([1, 0, 255]));
          box.commit();
        } finally {
          box.close();
        }
        expect(
          () => vault.unlockProfile(op.name, vaultPhrase),
          throwsA(isA<RevaultException>()),
        );
        final profile = vault.unlockProfile(op.name, phrase);
        try {
          final reader = profile.openLockbox(path);
          try {
            expect(reader.getFile('/payload'), [1, 0, 255]);
            expect(reader.commit, throwsA(isA<RevaultException>()));
          } finally {
            reader.close();
          }
          final writer = profile.openLockbox(
            path,
            writable: true,
            signer: signer,
          );
          try {
            writer.addFile('/updated', Uint8List.fromList([2]));
            writer.commit();
          } finally {
            writer.close();
          }
          final reopened = profile.openLockbox(path);
          try {
            expect(reopened.getFile('/updated'), [2]);
          } finally {
            reopened.close();
          }
        } finally {
          profile.close();
        }
      }
    },
  );
}
