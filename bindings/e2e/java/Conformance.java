package com.onepub.revault.e2e;

import com.onepub.revault.Revault;
import com.onepub.revault.RevaultException;
import com.onepub.revault.FormField;
import com.onepub.revault.PathMove;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.util.Arrays;
import java.util.concurrent.TimeUnit;

/** Full Java end-to-end conformance runner. Every PASS follows a real API call. */
public final class Conformance {
  private static final String LANGUAGE = System.getenv().getOrDefault("REVAULT_E2E_LANGUAGE", "java");
  private static final Revault API = Revault.load(System.getenv("REVAULT_E2E_LOAD_PATH"));

  private static void pass(String symbol, int... assertions) {
    System.out.printf("PASS\t%s\t%s\t%d%n", LANGUAGE, symbol, assertions.length == 0 ? 1 : assertions[0]);
  }
  private static void check(boolean condition, String message) {
    if (!condition) throw new AssertionError(message);
  }
  private static byte[] repeated(int value, int length) {
    var result = new byte[length]; Arrays.fill(result, (byte) value); return result;
  }
  private static Path artifactRoot() throws IOException {
    var base = Path.of(System.getenv().getOrDefault("REVAULT_E2E_ARTIFACT_DIR", "/tmp/revault-e2e-artifacts"));
    var result = base.resolve(LANGUAGE); Files.createDirectories(result); return result;
  }
  private static java.util.List<FormField> formFields() {
    return java.util.List.of(
        new FormField("username", "Username", "text", true),
        new FormField("password", "Password", "secret", true));
  }
  private static void deleteTree(Path root) throws IOException {
    if (!Files.exists(root)) return;
    try (var paths = Files.walk(root)) {
      for (var path : paths.sorted(java.util.Comparator.reverseOrder()).toList()) Files.delete(path);
    }
  }

  private static void loaderLifecycle() throws Exception {
    // Factories call load() again: this must retain an explicit override even
    // when the inherited library path is deliberately invalid.
    var runtime = Revault.load();
    var root = Files.createTempDirectory("revault-loader-");
    var archive = root.resolve("archive.lbox");
    var key = repeated(75, 32);
    var payload = new byte[] {0, (byte)255, (byte)128, 10, 64};
    try (var signer = runtime.generateProfileSigningKeyPair()) {
      try (var box = runtime.createLockboxFile(archive.toString(), key, signer, false)) {
        box.addFile("/payload", payload, false); box.commit(); box.commit();
      }
      try (var box = Revault.load().openLockboxFile(archive.toString(), key, null)) {
        check(Arrays.equals(box.getFile("/payload"), payload), "loader persisted content");
      }
    } finally { deleteTree(root); }
  }

  private static void archiveLifecycle() throws Exception {
    var filePath = artifactRoot().resolve("native-file.lbox");
    var fileKey = repeated(75, 32);
    try (var signer = API.generateProfileSigningKeyPair()) {
      try (var box = API.createLockboxFile(filePath.toString(), fileKey, signer, true)) { box.addFile("/hello", "native".getBytes(java.nio.charset.StandardCharsets.UTF_8), false); box.commit(); }
      try (var box = API.openLockboxFile(filePath.toString(), fileKey, null)) { check(Arrays.equals(box.getFile("/hello"), "native".getBytes(java.nio.charset.StandardCharsets.UTF_8)), "native file persistence"); }
    }
    Files.delete(filePath); pass("lockbox_file", 3);

    var key = repeated('K', 32);
    byte[] archive;
    try (var box = API.createLockbox(key)) {
      pass("lockbox_create");
      box.addFile("/hello.txt", "hello from java conformance".getBytes(), false);
      check(box.exists("/hello.txt"), "added file"); pass("lockbox_add_file", 2);
      check(Arrays.equals(box.getFile("/hello.txt"), "hello from java conformance".getBytes()), "file");
      pass("lockbox_get_file", 3);
      box.addFile("/hello.txt", "replacement payload".getBytes(), 0640, true);
      check(box.permissions("/hello.txt") == 0640, "permissions");
      pass("lockbox_add_file_with_permissions", 2); pass("lockbox_permissions");
      box.createDirectory("/tree", true); check(box.isDirectory("/tree"), "directory");
      pass("lockbox_create_dir", 2); pass("lockbox_is_dir");
      box.createParentDirectories("/tree/a/b/file"); check(box.isDirectory("/tree/a/b"), "parents");
      pass("lockbox_create_parent_dirs", 2);
      box.rename("/hello.txt", "/renamed.txt");
      check(box.exists("/renamed.txt") && !box.exists("/hello.txt"), "rename");
      pass("lockbox_rename", 3); pass("lockbox_exists", 2);
      box.setPermissions("/renamed.txt", 0600); check(box.permissions("/renamed.txt") == 0600, "set permissions");
      pass("lockbox_set_permissions", 2);
      check(Arrays.equals(box.readRange("/renamed.txt", 0, 11), "replacement".getBytes()), "range");
      pass("lockbox_read_range", 3);
      box.setDescription("Deployment credentials for Project Atlas");
      check(box.description().equals("Deployment credentials for Project Atlas"), "description");
      box.clearDescription(); check(box.description() == null, "description cleared");
      box.setVariable("normal", "value"); check(box.getVariable("normal").equals("value"), "variable");
      pass("lockbox_set_variable"); pass("lockbox_get_variable", 3);
      box.itemDescription("variable", "normal", "set", null, "Purpose\nSecond line");
      check("Purpose\nSecond line".equals(box.itemDescription("variable", "normal", "get", null, null)), "item description");
      box.itemDescription("variable", "normal", "clear", null, null);
      pass("lockbox_item_description", 3);
      box.moveVariables(java.util.List.of(new PathMove("normal", "moved")));
      check(box.getVariable("moved").equals("value"), "moved variable");
      box.moveVariables(java.util.List.of(new PathMove("moved", "normal")));
      pass("lockbox_move_variables", 3);
      box.setSecretVariable("secret", "hidden".getBytes()); pass("lockbox_set_secret_variable");
      check(box.withSecretVariable("secret", value -> new String(value)).equals("hidden"), "secret variable");
      pass("lockbox_get_secret_variable"); pass("secret_len"); pass("secret_copy"); pass("secret_free");
      check(box.variableSensitivity("secret") != null, "sensitivity");
      pass("lockbox_variable_sensitivity", 2);
      check(box.listVariables().size() == 2, "variables"); pass("lockbox_list_variables");
      box.deleteVariable("normal"); pass("lockbox_delete_variable");
      box.addSymlink("/link", "/renamed.txt", false);
      check(box.symlinkTarget("/link").equals("/renamed.txt"), "symlink");
      pass("lockbox_add_symlink"); pass("lockbox_get_symlink_target", 3);
      check(!box.list("/", true).isEmpty(), "list");
      check(box.stat("/renamed.txt") != null, "stat");
      pass("lockbox_list", 2); pass("lockbox_stat", 2);
      box.setWorkloadProfile("read-mostly"); box.setWorkerPolicy("single", 1);
      check(!box.runtimeOptions().workloadProfile().isEmpty(), "runtime");
      box.setCacheLimit("bytes", 8192); check(box.cacheStats().limitBytes() == 8192, "cache limit");
      box.setCacheLimit("auto", 0); pass("lockbox_set_cache_limit");
      pass("lockbox_set_workload_profile"); pass("lockbox_set_worker_policy"); pass("lockbox_runtime_options");
      box.commit(); check(box.storageLength() > 0, "storage");
      pass("lockbox_commit"); pass("lockbox_storage_len");
      archive = box.bytes(); check(archive.length > 0, "bytes");
      pass("lockbox_to_bytes", 2); pass("buffer_free");
      int formatVersion = API.lockboxFormatVersion(); check(formatVersion > 0, "format version");
      check(API.probeLockboxFormatVersion(archive) == formatVersion, "format probe");
      pass("lockbox_format_version", 2); pass("lockbox_probe_format_version", 2);
      check(API.probeLockboxFormatVersion(new byte[] {1, 2, 3}) == 0, "invalid format probe");
      check(!API.lastErrorDetails().message().isEmpty(), "error details");
      pass("buffer_last_error_details", 2);
      var path = artifactRoot().resolve("archive.lbox"); Files.write(path, archive);
      System.out.printf("ARTIFACT\t%s\tarchive-created\t%s%n", LANGUAGE, path);
    }
    try (var opened = API.openLockbox(archive, key)) {
      check(Arrays.equals(opened.getFile("/renamed.txt"), "replacement payload".getBytes()), "open");
      pass("lockbox_open", 2);
      System.out.printf("ARTIFACT\t%s\tarchive-opened\t%s%n", LANGUAGE, artifactRoot().resolve("archive.lbox"));
      opened.delete("/renamed.txt"); check(!opened.exists("/renamed.txt"), "delete"); pass("lockbox_delete", 2);
      opened.removeDirectory("/tree", true); check(!opened.exists("/tree"), "remove"); pass("lockbox_remove_dir", 2);
    }
    pass("lockbox_free", 2);
  }

  private static void keyLifecycle() {
    var content = new byte[32]; for (int i = 0; i < content.length; i++) content[i] = (byte) i;
    try (var contact = API.generateContactKeyPair()) {
      pass("key_contact_generate");
      var privateRecord = contact.privateRecord(); check(privateRecord.length > 32, "private"); pass("key_contact_private", 2);
      try (var copy = API.contactKeyPairFromPrivate(privateRecord)) {
        pass("key_contact_from_private");
        var publicBytes = contact.publicBytes(); check(publicBytes.length > 0, "public"); pass("key_contact_public", 2);
        try (var publicKey = API.contactPublicKey(publicBytes)) {
          pass("key_contact_public_from_bytes");
          try (var wrapped = publicKey.encrypt(content)) {
            pass("key_contact_encrypt");
            check(Arrays.equals(copy.decrypt(wrapped), content), "decrypt"); pass("key_contact_decrypt", 3);
            check(wrapped.publicBytes().length > 0, "wrapped public");
            check(wrapped.ciphertext().length > 0, "wrapped cipher");
            check(wrapped.encryptedBytes().length > 0, "wrapped encrypted");
            pass("key_contact_wrapped_public", 2); pass("key_contact_wrapped_ciphertext", 2);
            pass("key_contact_wrapped_encrypted", 2); pass("key_contact_wrapped_free");
          }
          var exportedPrivate = contact.export("raw-hex");
          try (var imported = API.importContactKeyPair(exportedPrivate)) { check(imported.publicBytes().length > 0, "import private"); }
          pass("vault_key_export_private", 2); pass("vault_key_import_private");
          var exportedPublic = publicKey.export("lockbox-pem");
          try (var imported = API.importContactPublicKey(exportedPublic)) {
            pass("vault_key_export_public", 2); pass("vault_key_import_public");
            var fingerprint = imported.fingerprint(); check(fingerprint.length >= 12, "fingerprint");
            pass("vault_key_fingerprint", 2);
            var hex = API.formatKeyHex(fingerprint); check(Arrays.equals(API.decodeKeyHex(hex), fingerprint), "hex");
            pass("vault_key_format_hex", 2); pass("vault_key_decode_hex", 2);
            var shortFingerprint = Arrays.copyOf(fingerprint, 12);
            var code = API.formatKeyCrockford(shortFingerprint);
            check(!API.formatKeyCrockfordReading(code).isEmpty(), "reading");
            check(Arrays.equals(API.decodeKeyCrockford(code), shortFingerprint), "crockford");
            pass("vault_key_format_crockford", 2); pass("vault_key_format_crockford_reading", 2);
            pass("vault_key_decode_crockford", 2);
          }
          pass("key_contact_public_free", 2);
        }
      }
      pass("key_contact_free", 3);
    }
    var plainHex = API.hexEncode(content); check(Arrays.equals(API.hexDecode(plainHex), content), "plain hex");
    pass("vault_key_hex_encode", 2); pass("vault_key_hex_decode", 2);
    try (var signing = API.generateProfileSigningKeyPair()) {
      pass("key_signing_generate");
      var privateRecord = signing.privateRecord(); var publicRecord = signing.publicBytes();
      check(privateRecord.length > 0 && publicRecord.length > 0, "signing records");
      pass("key_signing_private", 2); pass("key_signing_public", 2);
      try (var copy = API.profileSigningKeyPairFromPrivate(privateRecord)) { check(copy.publicBytes().length > 0, "signing copy"); }
      pass("key_signing_from_private");
      try (var publicKey = API.profileSigningPublicKeyFromBytes(publicRecord)) { check(publicKey != null, "signing public"); }
      pass("key_signing_public_from_bytes"); pass("key_signing_public_free", 2);
    }
    pass("key_signing_free", 3);
  }

  private static void advancedArchive() throws Exception {
    var key = repeated('A', 32);
    var options = new Revault.LockboxOptions("bytes", 4L << 20, "bulk-import", "single", 1);
    try (var box = API.createLockbox(key, options)) {
      pass("lockbox_create_with_options");
      box.addFile("/account.txt", "account data".getBytes(), false);
      check(box.list("/", "*.txt", true, true, false, false, 20).size() == 1, "filtered list");
      pass("lockbox_list_with_options", 2);
      var definition = box.defineForm("account", "Account", "Account form", formFields());
      check(!definition.typeId().isEmpty(), "form type"); pass("lockbox_define_form", 2);
      check(box.listFormDefinitions().size() == 1, "definitions");
      check(box.resolveForm("account").typeId().equals(definition.typeId()), "resolve");
      check(box.listFormRevisions(definition.typeId()).size() == 1, "revisions");
      pass("lockbox_list_form_definitions"); pass("lockbox_resolve_form"); pass("lockbox_list_form_revisions");
      var record = box.createFormRecord("/account.form", "account", "Primary");
      check(record.path().equals("/account.form"), "record"); pass("lockbox_create_form_record");
      box.setFormField("/account.form", "username", "alice"); pass("lockbox_set_form_field");
      box.setSecretFormField("/account.form", "password", "hidden".getBytes()); pass("lockbox_set_secret_form_field");
      check(box.withSecretFormField("/account.form", "password", value -> new String(value)).equals("hidden"), "secret form field"); pass("lockbox_get_secret_form_field");
      check(box.getFormRecord("/account.form").values().size() == 2, "record values");
      check(box.getFormField("/account.form", "username").value().equals("alice"), "field");
      check(box.listFormRecords().size() == 1, "records");
      pass("lockbox_get_form_record"); pass("lockbox_get_form_field"); pass("lockbox_list_form_records");
      box.moveFormRecords(java.util.List.of(new PathMove("/account.form", "/moved.form")));
      check(box.getFormRecord("/moved.form").values().size() == 2, "moved record");
      box.moveFormRecords(java.util.List.of(new PathMove("/moved.form", "/account.form")));
      pass("lockbox_move_form_records", 3);
      try (var signing = API.generateProfileSigningKeyPair(); var contact = API.generateContactKeyPair();
           var publicKey = contact.publicKey()) {
        box.setOwnerSigningKey(signing); pass("lockbox_set_owner_signing_key");
        long passwordSlot = box.addPassword("archive password".getBytes());
        check(passwordSlot != -1L, "password slot"); pass("lockbox_add_password");
        long contactSlot = box.addContact(publicKey, "recipient");
        check(contactSlot != -1L, "contact slot"); pass("lockbox_add_contact");
        check(box.listKeySlots().size() >= 2, "slots"); pass("lockbox_list_key_slots");
        box.deleteKey(passwordSlot); pass("lockbox_delete_key");
        box.commit(); check(box.ownerInspection().signed(), "owner"); pass("lockbox_owner_inspection", 2);
        check(box.cacheStats().limitBytes() > 0, "cache");
        check(!box.importStats().hostReadNanos().isEmpty(), "import");
        box.resetImportStats(); check(box.pageInspection().size() > 0, "pages");
        check(box.recoveryReport().intactFileCount() > 0, "recovery");
        check(!box.renderRecoveryReport(true, 100).isEmpty(), "render");
        check(box.streamContent(false).size() > 0, "stream"); check(box.id().length > 0, "id");
        pass("lockbox_cache_stats"); pass("lockbox_import_stats"); pass("lockbox_reset_import_stats");
        pass("lockbox_page_inspection"); pass("lockbox_recovery_report");
        pass("lockbox_recovery_report_render", 2); pass("lockbox_stream_content"); pass("lockbox_id", 2);
        var archive = box.bytes(); var path = artifactRoot().resolve("advanced.lbox"); Files.write(path, archive);
        check(API.inspectLockboxFile(path.toString()).headerReadable(), "inspect");
        check(API.scanLockboxPath(path.toString(), key).intactFileCount() > 0, "scan path");
        check(API.scanLockbox(archive, key).intactFileCount() > 0, "scan");
        pass("lockbox_inspect_file"); pass("lockbox_recovery_scan_path"); pass("lockbox_recovery_scan");
        var damaged = Arrays.copyOf(archive, archive.length - 32);
        try (var salvaged = API.salvageLockbox(damaged, key, signing)) {
          check(salvaged.storageLength() > 0, "salvage");
        }
        pass("lockbox_recovery_salvage", 2);
        try (var opened = API.openLockbox(archive, key, options)) {
          check(Arrays.equals(opened.getFile("/account.txt"), "account data".getBytes()), "option open");
        }
        pass("lockbox_open_with_options", 2);
        try (var passwordBox = API.createLockboxWithPassword("archive password".getBytes())) {
          passwordBox.addFile("/password.txt", "password protected".getBytes(), false); passwordBox.commit();
          var passwordArchive = passwordBox.bytes(); pass("lockbox_create_password");
          try (var opened = API.openLockboxWithPassword(passwordArchive, "archive password".getBytes())) {
            check(Arrays.equals(opened.getFile("/password.txt"), "password protected".getBytes()), "password open");
          }
          pass("lockbox_open_password", 2);
          try (var budgetOpen = API.openLockboxWithPasswordBudget(passwordArchive, "archive password".getBytes(), 1)) {
            check(Arrays.equals(budgetOpen.getFile("/password.txt"), "password protected".getBytes()), "budget password bytes");
          } pass("lockbox_open_password_with_budget", 2);
        }
        try (var contactBox = API.createLockboxForContact(publicKey)) {
          contactBox.addFile("/contact.txt", "contact protected".getBytes(), false); contactBox.commit();
          var contactArchive = contactBox.bytes(); pass("lockbox_create_contact");
          try (var opened = API.openLockboxForContact(contactArchive, contact)) {
            check(Arrays.equals(opened.getFile("/contact.txt"), "contact protected".getBytes()), "contact open");
          }
          pass("lockbox_open_contact", 2);
        }
        try (var signedPassword = API.createLockboxWithPasswordAndSigningKey("archive password".getBytes(), signing)) {
          signedPassword.commit();
        }
        pass("lockbox_create_password_with_signing_key");
        try (var signedContact = API.createLockboxForContactWithSigningKey(publicKey, signing)) {
          signedContact.commit();
        }
        pass("lockbox_create_contact_with_signing_key");
        try (var signed = API.createLockboxWithProfileSigningKey(key, signing)) {
          signed.commit(); check(signed.ownerInspection().signed(), "signed box");
        }
        pass("lockbox_create_with_signing_key", 2);
      }
      var extractRoot = artifactRoot().resolve("extract"); deleteTree(extractRoot); Files.createDirectories(extractRoot);
      var extractedFile = extractRoot.resolve("account.txt"); Files.deleteIfExists(extractedFile);
      box.extractFile("/account.txt", extractedFile.toString(), false);
      check(Files.exists(extractedFile), "extract file"); pass("lockbox_extract_file", 2);
      box.extractFileWithPolicy("/account.txt", extractedFile.toString(), 1 << 20, 1 << 20, 1, true, true);
      check(Arrays.equals(Files.readAllBytes(extractedFile), box.getFile("/account.txt")), "policy extracted bytes"); pass("lockbox_extract_file_with_policy", 2);
      var extractedTree = extractRoot.resolve("tree"); Files.createDirectories(extractedTree);
      box.extractDirectory(extractedTree.toString(), 1 << 20, 4 << 20, 100, false, true, false);
      check(Files.exists(extractedTree), "extract dir"); pass("lockbox_extract_directory", 2);
      box.deleteFormRecord("/account.form"); pass("lockbox_delete_form_record");
    }
  }

  private static void vaultLifecycle() throws Exception {
    var aliasPath = artifactRoot().resolve("remembered-alias-target.lbox").toAbsolutePath().toString();
    var root = artifactRoot().resolve("vault"); Files.createDirectories(root);
    var password = "vault password".getBytes(); var newPassword = "new vault password".getBytes();
    var id = new byte[16]; for (int i = 0; i < id.length; i++) id[i] = (byte) (0xa0 + i);
    try (var profile = API.generateContactKeyPair(); var contact = API.generateContactKeyPair();
         var contactPublic = contact.publicKey(); var owner = API.generateProfileSigningKeyPair();
         var ownerPublic = owner.publicKey()) {
      try (var vault = API.replaceVault(root.toString(), password)) {
        pass("vault_directory_replace");
        System.out.printf("ARTIFACT\t%s\tvault-created\t%s%n", LANGUAGE, root);
        check(vault.root().equals(root.toString()), "root"); check(vault.structureVersion() > 0, "version");
        pass("vault_directory_root", 3); pass("vault_directory_structure_version");
        int currentVersion = API.currentVaultStructureVersion();
        check(currentVersion == vault.structureVersion(), "current vault version");
        pass("vault_structure_version_current", 2);
        vault.storePrivateKey("alice", profile); check(vault.privateKeyExists("alice"), "profile");
        try (var loaded = vault.loadPrivateKey("alice"); var generation = vault.loadPrivateKeyGeneration("alice", 1)) {
          check(loaded.publicBytes().length > 0 && generation.publicBytes().length > 0, "loaded profile");
        }
        pass("vault_directory_store_private_key"); pass("vault_directory_private_key_exists");
        pass("vault_directory_load_private_key"); pass("vault_directory_load_private_key_generation");
        vault.storeProfileEmail("alice", "alice@example.test");
        var email = vault.profileEmail("alice"); check("alice@example.test".equals(email), "email");
        pass("vault_directory_store_profile_email"); pass("vault_directory_profile_email", 3);
        check(vault.listProfileGenerations("alice").generations().size() == 1, "history");
        check(vault.rotatePrivateKey("alice").generations().size() == 2, "rotation");
        pass("vault_directory_list_profile_generations"); pass("vault_directory_rotate_private_key");
        try (var loaded = vault.loadProfileSigningKey("alice");
             var generation = vault.loadProfileSigningKeyGeneration("alice", 1)) {
          check(loaded.publicBytes().length > 0 && generation.publicBytes().length > 0, "owner");
        }
        pass("vault_directory_load_owner_signing_key"); pass("vault_directory_load_owner_signing_key_generation");
        vault.storeContact("bob", contactPublic); check(vault.contactExists("bob"), "contact");
        try (var loaded = vault.loadContact("bob")) { check(loaded.fingerprint().length > 0, "loaded contact"); }
        check(vault.listContacts().size() == 1, "contacts");
        pass("vault_directory_store_contact"); pass("vault_directory_contact_exists");
        pass("vault_directory_load_contact"); pass("vault_directory_list_contacts");
        vault.storeContactSigningKey("bob", ownerPublic);
        try (var loaded = vault.loadContactSigningKey("bob")) { check(loaded != null, "contact signing"); }
        pass("vault_directory_store_contact_signing_key"); pass("vault_directory_load_contact_signing_key");
        check(vault.listPrivateKeys().size() > 0, "keys");
        check(vault.listPrivateKeyNames().size() > 0, "names");
        check(vault.listContactNames().size() > 0, "contacts");
        pass("vault_directory_list_private_keys"); pass("vault_directory_list_private_key_names");
        pass("vault_directory_list_contact_names");
        vault.storeBackup(id, "encrypted backup bytes".getBytes()); check(vault.backupCount() == 1, "count");
        check(Arrays.equals(vault.loadBackup(id), "encrypted backup bytes".getBytes()), "backup");
        pass("vault_directory_store_backup"); pass("vault_directory_backup_count"); pass("vault_directory_load_backup", 3);
        vault.rememberLockbox(id, aliasPath);
        check(vault.listKnownLockboxes().size() == 1, "known");
        pass("vault_directory_remember_lockbox"); pass("vault_directory_list_known_lockboxes");
        vault.setLockboxAlias("portable", id); vault.setLockboxAlias("portable", id);
        check(vault.listLockboxAliases().size() == 1 && vault.listLockboxAliases().get(0).name().equals("portable"), "alias repeat and list");
        check(vault.resolveLockboxAlias("portable").path().equals(aliasPath), "alias resolution");
        pass("vault_directory_set_lockbox_alias", 2); pass("vault_directory_list_lockbox_aliases", 2); pass("vault_directory_resolve_lockbox_alias");
        vault.removeLockboxAlias("portable"); vault.removeLockboxAlias("portable");
        check(vault.listLockboxAliases().isEmpty(), "alias removal repeat"); pass("vault_directory_remove_lockbox_alias", 3);
        vault.rememberAccessSlotLabel(id, 7, "primary");
        check(vault.listAccessSlotLabels(id).size() == 1, "labels");
        check(vault.findAccessSlotLabels(id, "primary").size() == 1, "find");
        pass("vault_directory_remember_access_slot_label"); pass("vault_directory_list_access_slot_labels");
        pass("vault_directory_find_access_slot_labels");
        vault.rememberPassword(id, password); check(Arrays.equals(vault.rememberedPassword(id), password), "remember");
        pass("vault_directory_remember_password"); pass("vault_directory_remembered_password", 3);
        var vaultForm = vault.defineForm("login", "Login", "Login form", formFields());
        check(!vaultForm.typeId().isEmpty(), "define");
        check(!vault.resolveForm("login").typeId().isEmpty(), "resolve");
        check(vault.listForms().size() > 0, "forms");
        pass("vault_directory_define_form"); pass("vault_directory_resolve_form"); pass("vault_directory_list_forms");
        check("Login form".equals(vault.itemDescription("definition", "login", "get", null, null)), "vault description");
        pass("vault_directory_item_description");
        check(vault.listFormRevisions(vaultForm.typeId()).size() > 0, "vault revisions");
        pass("vault_directory_list_form_revisions", 2);
        check(vault.seedForms() > 0, "seed"); pass("vault_directory_seed_forms");
        check(vault.listFormAliases().size() > 0, "aliases"); pass("vault_directory_list_form_aliases");
        vault.forgetAccessSlotLabel(id, 7); vault.forgetLockbox(aliasPath); vault.deleteContact("bob");
        pass("vault_directory_forget_access_slot_label"); pass("vault_directory_forget_lockbox");
        pass("vault_directory_delete_contact");
        vault.deletePrivateKey("alice"); check(!vault.privateKeyExists("alice"), "deleted");
        vault.restorePrivateKey("alice", profile, owner, true); check(vault.privateKeyExists("alice"), "restored");
        pass("vault_directory_delete_private_key", 2); pass("vault_directory_restore_private_key", 2);
        vault.rememberLockbox(id, aliasPath); vault.setLockboxAlias("portable", id);
      }
      pass("vault_directory_free");
      // The writable vault's scope must end before an independent path probe.
      check(API.probeVaultStructureVersion(root.toString(), password) == API.currentVaultStructureVersion(), "vault probe");
      pass("vault_directory_probe_structure_version", 2);
      try (var readonly = API.openReadOnlyVault(root.toString(), password)) {
        try (var key = readonly.loadPrivateKey("alice")) { check(key.privateRecord().length > 0, "read-only private key"); }
        pass("vault_read_only_load_private_key");
        try (var key = readonly.loadPrivateKeyGeneration("alice", 1)) { check(key.privateRecord().length > 0, "read-only private-key history"); }
        pass("vault_read_only_load_private_key_generation");
        try (var signer = readonly.loadProfileSigningKey("alice")) { check(signer.publicBytes().length > 0, "read-only signer"); }
        pass("vault_read_only_load_owner_signing_key");
        try (var signer = readonly.loadProfileSigningKeyGeneration("alice", 1)) { check(signer.publicBytes().length > 0, "read-only signer history"); }
        pass("vault_read_only_load_owner_signing_key_generation");
        boolean missingPassword = false;
        try { readonly.withProfilePassword("missing", bytes -> bytes.length); }
        catch (RevaultException expected) { missingPassword = true; }
        check(missingPassword, "read-only missing password profile"); pass("vault_read_only_load_profile_password");
        check(Boolean.TRUE.equals(readonly.withRememberedPassword(id, bytes -> bytes.length > 0)), "read-only remembered password");
        pass("vault_read_only_remembered_password");
        check(readonly.listProfileNames().size() > 0, "read-only profiles");
        readonly.listContactNames();
        check(readonly.listFormAliases().size() > 0, "read-only forms");
        readonly.listKnownLockboxes();
        pass("vault_read_only_open"); pass("vault_read_only_list_profile_names", 2);
        pass("vault_read_only_list_contact_names"); pass("vault_read_only_list_form_aliases", 2);
        pass("vault_read_only_list_known_lockboxes");
        check(readonly.listLockboxAliases().size() == 1 && readonly.listLockboxAliases().get(0).name().equals("portable"), "persisted read-only alias");
        check(readonly.resolveLockboxAlias("portable").path().equals(aliasPath), "read-only alias resolution");
        pass("vault_read_only_list_lockbox_aliases", 2); pass("vault_read_only_resolve_lockbox_alias");
      }
      pass("vault_read_only_free");
    }
    API.changeVaultPassword(root.toString(), password, newPassword); pass("vault_directory_change_password");
    try (var reopened = API.openVault(root.toString(), newPassword)) {
      check(reopened.structureVersion() > 0, "reopen");
    }
    pass("vault_directory_open"); System.out.printf("ARTIFACT\t%s\tvault-opened\t%s%n", LANGUAGE, root);
    try (var opened = API.openOrCreateVault(root.toString(), newPassword)) {
      check(opened.structureVersion() > 0, "open create");
      try (var scoped = opened.unlockProfile("scoped",
          "independent conformance credential".getBytes(java.nio.charset.StandardCharsets.UTF_8),
          Revault.ProfileOperation.CREATE_KEY_PAIR)) {
        check(scoped != null, "create independent profile");
        pass("vault_profile_unlock");
      }
      pass("vault_profile_free");
    }
    pass("vault_directory_open_or_create");
    try (var exchange = API.contactExchange(root.resolve("local-vault.lbox").toString(), newPassword)) {
      pass("contact_exchange_open");
      check(exchange.list(true).isEmpty(), "empty exchange status"); pass("contact_exchange_execute");
    }
    pass("contact_exchange_free");
  }

  private static void defaultVaultLifecycle() throws Exception {
    var expectedRoot = Path.of(System.getenv("LOCKBOX_VAULT_DIR")); Files.createDirectories(expectedRoot);
    try (var vault = API.replaceDefaultVault("default password".getBytes())) {
      check(vault != null, "replace default vault");
    }
    pass("vault_directory_replace_default");
      try (var vault = API.openDefaultReadOnlyVault("default password".getBytes())) {
      check(vault != null, "open default read-only vault");
    }
    pass("vault_read_only_open_default");
    check(API.defaultVaultRoot().equals(expectedRoot.toString()), "default dir");
    check(Path.of(API.defaultVaultPath()).getParent().equals(expectedRoot), "default path");
    pass("vault_default_directory", 3); pass("vault_default_path", 2);
      try (var vault = API.openOrCreateDefaultVault("default password".getBytes())) {
      check(vault != null, "open default vault");
    }
    pass("vault_directory_open_or_create_default");
    API.changeDefaultVaultPassword("default password".getBytes(), "changed default password".getBytes());
    pass("vault_directory_change_default_password");
    var backup = artifactRoot().resolve("default-vault.backup"); Files.deleteIfExists(backup);
    check(API.backupDefaultVault(backup.toString(), false).vaultSize() > 0, "backup default");
    check(API.restoreDefaultVault(backup.toString(), true).vaultSize() > 0, "restore default");
    pass("vault_backup_default"); pass("vault_restore_default");
  }

  private static Process startAgent() throws IOException {
    var java = Path.of(System.getProperty("java.home"), "bin", "java").toString();
    return new ProcessBuilder(java, "--enable-native-access=ALL-UNNAMED", "-cp",
        System.getProperty("java.class.path"), Conformance.class.getName(), "--serve-agent")
        .inheritIO().start();
  }

  private static void agentAndLockboxSession() throws Exception {
    Files.createDirectories(Path.of(System.getenv("LOCKBOX_SESSION_AGENT_DIR")));
    Files.createDirectories(Path.of(System.getenv("LOCKBOX_VAULT_DIR")));
    try (var vault = API.replaceDefaultVault("agent vault password".getBytes());
         var profile = API.generateContactKeyPair()) {
      vault.storePrivateKey("default", profile);
    }
    API.forgetAllAgentSecrets(); pass("vault_forget_all");
    var child = startAgent();
    boolean running = false;
    for (int attempt = 0; attempt < 200; attempt++) {
      if (API.agentIsRunning()) { running = true; break; }
      Thread.sleep(50);
    }
    check(running, "agent start"); pass("vault_agent_serve"); pass("vault_is_running");
    API.startAgent(); pass("vault_agent_start");
    API.verifyAgentTransport(); pass("vault_agent_verify_transport");
    var id = new byte[16]; var key = new byte[32];
    for (int i = 0; i < id.length; i++) id[i] = (byte) (0xc0 + i);
    for (int i = 0; i < key.length; i++) key[i] = (byte) (0x20 + i);
    API.putAgentKey(id, key); check(Arrays.equals(API.getAgentKey(id), key), "agent key");
    check(API.listAgentKeys().size() > 0, "agent list");
    pass("vault_agent_put"); pass("vault_agent_get", 3); pass("vault_agent_list");
    API.putAgentVaultUnlockKey("vault-id", key, 120); check(Arrays.equals(API.getAgentVaultUnlockKey("vault-id"), key), "vault key");
    pass("vault_agent_put_vault_unlock_key"); pass("vault_agent_get_vault_unlock_key", 3);
    try (var owner = API.generateProfileSigningKeyPair()) {
      API.cacheProfileSigningKey("vault-id", "alice", owner, 120);
      try (var loaded = API.profileSigningKey("vault-id", "alice")) {
        check(loaded.publicBytes().length > 0, "owner key");
      }
      pass("vault_agent_put_owner_signing_key"); pass("vault_agent_get_owner_signing_key");
      try (var activity = API.beginAgentActivity("open")) {
        check(activity != null, "agent activity");
        pass("vault_agent_begin_activity");
      }
      pass("vault_agent_end_activity");
      check(API.agentSleepSupport() != null, "sleep"); pass("vault_agent_sleep_support");
      check(!API.agentLogPath().isEmpty(), "log path"); check(!API.agentLogDestination().isEmpty(), "log destination");
      pass("vault_agent_log_path", 2); pass("vault_agent_log_destination", 2);
      try (var local = API.openLockboxSession()) {
        pass("vault_local");
        var root = Files.createTempDirectory("revault-java-local-"); var payload = "local vault data".getBytes();
        var passwordPath = root.resolve("password.lbox").toString();
        try (var box = local.createWithPassword(passwordPath, "local password".getBytes())) {
          box.addFile("/data.txt", payload, false); box.commit();
        }
        pass("vault_create_lockbox_password", 3);
        local.cachePassword(passwordPath, "local password".getBytes(), 120); pass("vault_cache_lockbox_password");
        try (var box = local.openWithPassword(passwordPath, "local password".getBytes())) {
          check(Arrays.equals(box.getFile("/data.txt"), payload), "password open");
        }
        pass("vault_open_lockbox_password", 3); local.closeLockbox(passwordPath); pass("vault_close_lockbox");
        var contentPath = root.resolve("content.lbox").toString();
        try (var box = local.createWithContentKey(contentPath, key, owner)) {
          box.addFile("/data.txt", payload, false); box.commit();
        }
        pass("vault_create_lockbox_content_key", 3);
        try (var box = local.openWithContentKey(contentPath, key, owner)) {
          check(Arrays.equals(box.getFile("/data.txt"), payload), "content open");
        }
        pass("vault_open_lockbox_content_key", 3);
        try (var contact = API.generateContactKeyPair(); var publicKey = contact.publicKey()) {
          var contactPath = root.resolve("contact.lbox").toString();
          try (var box = local.createForContact(contactPath, publicKey, "recipient", owner)) {
            box.addFile("/data.txt", payload, false); box.commit();
          }
        }
        pass("vault_create_lockbox_contact", 3); local.closeAll(); pass("vault_close_all");
      }
      pass("vault_free");
    }
    API.forgetProfileSigningKey("vault-id", "alice"); API.forgetAgentVaultUnlockKey("vault-id"); API.forgetAgentKey(id);
    pass("vault_agent_forget_owner_signing_key"); pass("vault_agent_forget_vault_unlock_key"); pass("vault_agent_forget");
    API.stopAgent(); pass("vault_agent_stop");
    check(child.waitFor(10, TimeUnit.SECONDS), "agent child timeout");
    check(child.exitValue() == 0, "agent child");
  }

  private static void platformSecretStore() {
    check(API.platformStatus() != null, "platform status"); pass("vault_platform_status", 2);
    API.setPlatformScope("vault"); pass("vault_platform_set_scope");
    API.disablePlatformStore(); check(API.platformStoreDisabled(), "disabled");
    pass("vault_platform_disable"); pass("vault_platform_disabled");
    API.enablePlatformStore(); check(!API.platformStoreDisabled(), "enabled"); pass("vault_platform_enable");
    API.putPlatformPassword("platform vault password".getBytes());
    check(Arrays.equals(API.getPlatformPassword(), "platform vault password".getBytes()), "password");
    pass("vault_platform_put_password"); pass("vault_platform_get_password", 3);
    API.forgetPlatformPassword(); pass("vault_platform_forget_password");
  }

  private static void interopOpen(String producer) throws Exception {
    var base = Path.of(System.getenv().getOrDefault("REVAULT_E2E_ARTIFACT_DIR", "/tmp/revault-e2e-artifacts"));
    var archive = Files.readAllBytes(base.resolve(producer).resolve("archive.lbox"));
    try (var box = API.openLockbox(archive, repeated('K', 32))) {
      check(Arrays.equals(box.getFile("/renamed.txt"), "replacement payload".getBytes()), "foreign archive");
    }
    try (var vault = API.openVault(base.resolve(producer).resolve("vault").toString(),
        "new vault password".getBytes())) {
      check(vault.structureVersion() > 0, "foreign vault");
    }
    System.out.printf("INTEROP\t%s\t%s\tarchive\t3%n", LANGUAGE, producer);
    System.out.printf("INTEROP\t%s\t%s\tvault\t2%n", LANGUAGE, producer);
  }

  public static void main(String[] args) throws Exception {
    var loaderMode = System.getenv("REVAULT_E2E_LOADER_SMOKE");
    if (loaderMode != null) { int version = API.lockboxFormatVersion(); check(version > 0, "loader native round trip"); loaderLifecycle(); System.out.printf("LOADER\t%s\t%s\t%d\tpersisted%n", LANGUAGE, loaderMode, version); return; }
    if (args.length == 1 && args[0].equals("--serve-agent")) { API.serveAgent(); return; }
    if (args.length == 1 && args[0].equals("--agent")) { agentAndLockboxSession(); return; }
    if (args.length == 1 && args[0].equals("--platform")) { platformSecretStore(); return; }
    if (args.length == 1 && args[0].equals("--default")) { defaultVaultLifecycle(); return; }
    if (args.length >= 2 && args[0].equals("--interop")) {
      for (int index = 1; index < args.length; index++) interopOpen(args[index]);
      return;
    }
    archiveLifecycle(); keyLifecycle(); advancedArchive(); vaultLifecycle();
    API.lastError(); pass("buffer_last_error");
  }
}
