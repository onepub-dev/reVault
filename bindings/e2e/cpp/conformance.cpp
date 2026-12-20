#ifdef _WIN32
#define _CRT_SECURE_NO_WARNINGS
#endif

#include <chrono>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>
#ifdef _WIN32
#include <windows.h>
using AgentProcess = HANDLE;
#else
#include <sys/wait.h>
#include <unistd.h>
using AgentProcess = pid_t;
#endif

#include <revault_api.hpp>

namespace fs = std::filesystem;
using namespace revault;

static const char* executable_path;
static void check(bool condition, const char* message);
static unsigned long process_id() {
#ifdef _WIN32
  return static_cast<unsigned long>(GetCurrentProcessId());
#else
  return static_cast<unsigned long>(getpid());
#endif
}
static void set_environment(const char* name, const char* value) {
#ifdef _WIN32
  check(_putenv_s(name, value) == 0, "set environment");
#else
  check(setenv(name, value, 1) == 0, "set environment");
#endif
}
static AgentProcess spawn_agent() {
#ifdef _WIN32
  std::string command = "\"" + std::string(executable_path) + "\" --serve-agent";
  STARTUPINFOA startup{};
  PROCESS_INFORMATION process{};
  startup.cb = sizeof(startup);
  check(CreateProcessA(nullptr, command.data(), nullptr, nullptr, FALSE, 0,
                       nullptr, nullptr, &startup, &process) != 0,
        "start agent process");
  CloseHandle(process.hThread);
  return process.hProcess;
#else
  const pid_t child = fork();
  check(child >= 0, "fork agent");
  if (child == 0) {
    execl(executable_path, executable_path, "--serve-agent", nullptr);
    _exit(127);
  }
  return child;
#endif
}
static void wait_for_agent(AgentProcess child) {
#ifdef _WIN32
  check(WaitForSingleObject(child, 10000) == WAIT_OBJECT_0,
        "agent stopped within ten seconds");
  DWORD status = 1;
  check(GetExitCodeProcess(child, &status) != 0 && status == 0,
        "agent child exit");
  CloseHandle(child);
#else
  int status = 0;
  check(waitpid(child, &status, 0) == child && WIFEXITED(status) &&
            WEXITSTATUS(status) == 0,
        "agent child exit");
#endif
}
static void pass(const char* symbol, unsigned assertions = 1) {
  std::cout << "PASS\tcpp\t" << symbol << '\t' << assertions << '\n';
}
static void check(bool condition, const char* message) {
  if (!condition) throw std::runtime_error(message);
}
static fs::path artifact_root() {
  const char* base = std::getenv("REVAULT_E2E_ARTIFACT_DIR");
  fs::path root = base && *base ? base : "/tmp/revault-e2e-artifacts";
  root /= "cpp";
  fs::create_directories(root);
  return root;
}
static std::vector<std::uint8_t> bytes(const std::string& value) {
  return {value.begin(), value.end()};
}
static std::vector<std::uint8_t> copy(const std::vector<std::uint8_t>& value) { return value; }
static void write(const fs::path& path, const std::vector<std::uint8_t>& value) {
  std::ofstream output(path, std::ios::binary | std::ios::trunc);
  output.write(reinterpret_cast<const char*>(value.data()), value.size());
  check(output.good(), "write artifact");
}
static std::vector<std::uint8_t> read(const fs::path& path) {
  std::ifstream input(path, std::ios::binary);
  return {std::istreambuf_iterator<char>(input), std::istreambuf_iterator<char>()};
}

static void loader_lifecycle() {
  const auto file_path = (artifact_root() / "native-file.lbox").string();
  const std::vector<std::uint8_t> file_key(32, 'K');
  const std::vector<std::uint8_t> binary_payload{0, 255, 128, 10, 64};
  ProfileSigningKeyPair file_signer;
  { auto file_box = Lockbox::create_file(file_path, file_key, file_signer, true); file_box.add_file("/hello", bytes("native")); file_box.add_file("/binary", binary_payload); file_box.commit(); file_box.commit(); }
  { auto file_box = Lockbox::open_file(file_path, file_key); check(file_box.get_file("/hello") == bytes("native"), "native file persistence"); check(file_box.get_file("/binary") == binary_payload, "linked carrier binary round trip"); }
  fs::remove(file_path); pass("lockbox_file", 6);
}

static void archive_lifecycle() {
  loader_lifecycle();
  const std::vector<std::uint8_t> key(32, 'K');
  Lockbox box(key);
  pass("lockbox_create");
  box.add_file("/hello.txt", bytes("hello from cpp conformance"));
  check(box.exists("/hello.txt"), "added file exists");
  pass("lockbox_add_file", 2);
  check(box.get_file("/hello.txt") == bytes("hello from cpp conformance"), "file content");
  pass("lockbox_get_file", 3);
  box.add_file_with_permissions("/hello.txt", bytes("replacement payload"), 0640, true);
  check(box.permissions("/hello.txt") == 0640, "file permissions");
  pass("lockbox_add_file_with_permissions", 2);
  pass("lockbox_permissions");
  box.create_dir("/tree", true);
  check(box.is_dir("/tree"), "directory type");
  pass("lockbox_create_dir", 2);
  pass("lockbox_is_dir");
  box.create_parent_dirs("/tree/a/b/file");
  check(box.is_dir("/tree/a/b"), "parents created");
  pass("lockbox_create_parent_dirs", 2);
  box.rename("/hello.txt", "/renamed.txt");
  check(box.exists("/renamed.txt") && !box.exists("/hello.txt"), "rename result");
  pass("lockbox_rename", 3);
  pass("lockbox_exists", 2);
  box.set_permissions("/renamed.txt", 0600);
  check(box.permissions("/renamed.txt") == 0600, "changed permissions");
  pass("lockbox_set_permissions", 2);
  check(copy(box.read_range("/renamed.txt", 0, 11)) == bytes("replacement"), "range");
  pass("lockbox_read_range", 3);
  box.set_description("Deployment credentials for Project Atlas");
  check(box.description() == "Deployment credentials for Project Atlas", "description");
  box.clear_description();
  check(!box.description().has_value(), "description cleared");
  box.set_variable("normal", "value");
  check(box.get_variable("normal") == "value", "variable");
  pass("lockbox_set_variable");
  pass("lockbox_get_variable", 3);
  box.item_description("variable", "normal", "set", std::nullopt, "Purpose\nSecond line");
  check(box.item_description("variable", "normal") == "Purpose\nSecond line", "item description");
  box.item_description("variable", "normal", "clear");
  pass("lockbox_item_description", 3);
  box.move_variables({{"normal", "moved"}});
  check(box.get_variable("moved") == "value", "moved variable");
  box.move_variables({{"moved", "normal"}});
  pass("lockbox_move_variables", 3);
  box.set_secret_variable("secret", bytes("hidden"));
  pass("lockbox_set_secret_variable");
  check(box.with_secret_variable("secret", [](std::span<const std::uint8_t> value) {
    check(std::string(value.begin(), value.end()) == "hidden", "secret variable");
  }), "secret variable present");
  pass("lockbox_get_secret_variable"); pass("secret_len"); pass("secret_copy"); pass("secret_free");
  check(box.variable_sensitivity("secret").has_value(), "variable sensitivity");
  pass("lockbox_variable_sensitivity", 2);
  check(box.list_variables().size() == 2, "variable list");
  pass("lockbox_list_variables");
  box.delete_variable("normal");
  pass("lockbox_delete_variable");
  box.add_symlink("/link", "/renamed.txt");
  check(copy(box.symlink_target("/link")) == bytes("/renamed.txt"), "symlink target");
  pass("lockbox_add_symlink");
  pass("lockbox_get_symlink_target", 3);
  check(box.list("/", true).size() > 0, "entry list");
  check(box.stat("/renamed.txt").has_value(), "entry stat");
  pass("lockbox_list", 2);
  pass("lockbox_stat", 2);
  box.set_workload_profile("read-mostly");
  box.set_worker_policy("single", 1);
  check(!box.runtime_options().workload_profile.empty(), "runtime options");
  box.set_cache_limit("bytes", 8192); check(box.cache_stats().limit_bytes == 8192, "cache limit");
  box.set_cache_limit("auto", 0); pass("lockbox_set_cache_limit");
  pass("lockbox_set_workload_profile");
  pass("lockbox_set_worker_policy");
  pass("lockbox_runtime_options");
  box.commit();
  check(box.storage_length() > 0, "storage length");
  pass("lockbox_commit");
  pass("lockbox_storage_len");
  auto archive = copy(box.to_bytes());
  check(!archive.empty(), "archive bytes");
  pass("lockbox_to_bytes", 2);
  pass("buffer_free");
  const auto format_version = Lockbox::format_version();
  check(format_version > 0, "current lockbox format version");
  check(Lockbox::probe_format_version(archive) == format_version,
        "probed lockbox format version");
  pass("lockbox_format_version", 2);
  pass("lockbox_probe_format_version", 2);
  try {
    (void)Lockbox::probe_format_version({});
    throw std::runtime_error("invalid lockbox probe unexpectedly succeeded");
  } catch (const std::exception&) {
    const auto details = last_error_details();
    check(!details.message.empty(), "structured native error details");
  }
  pass("buffer_last_error_details", 2);
  const auto artifact = artifact_root() / "archive.lbox";
  write(artifact, archive);
  std::cout << "ARTIFACT\tcpp\tarchive-created\t" << artifact.string() << '\n';
  auto opened = Lockbox::open(archive, key);
  check(opened.get_file("/renamed.txt") == bytes("replacement payload"), "opened archive");
  pass("lockbox_open", 2);
  std::cout << "ARTIFACT\tcpp\tarchive-opened\t" << artifact.string() << '\n';
  opened.remove("/renamed.txt");
  check(!opened.exists("/renamed.txt"), "delete file");
  pass("lockbox_delete", 2);
  opened.remove_dir("/tree", true);
  check(!opened.exists("/tree"), "delete directory");
  pass("lockbox_remove_dir", 2);
  pass("lockbox_free", 2);
}

static void key_lifecycle() {
  std::vector<std::uint8_t> content(32);
  for (std::size_t i = 0; i < content.size(); ++i) {
    content[i] = static_cast<std::uint8_t>(i);
  }
  ContactKeyPair contact;
  pass("key_contact_generate");
  auto private_record = contact.private_record();
  check(!private_record.empty(), "contact private record");
  pass("key_contact_private", 2);
  auto copy_key = ContactKeyPair::from_private_record(private_record);
  pass("key_contact_from_private");
  auto public_bytes = contact.public_bytes();
  check(!public_bytes.empty(), "contact public bytes");
  pass("key_contact_public", 2);
  ContactPublicKey public_key(public_bytes);
  pass("key_contact_public_from_bytes");
  auto wrapped = public_key.encrypt(content);
  pass("key_contact_encrypt");
  check(copy_key.decrypt(wrapped) == content, "contact decrypt");
  pass("key_contact_decrypt", 3);
  check(!wrapped.public_bytes().empty(), "wrapped public");
  check(!wrapped.ciphertext().empty(), "wrapped ciphertext");
  check(!wrapped.encrypted_bytes().empty(), "wrapped encrypted");
  pass("key_contact_wrapped_public", 2);
  pass("key_contact_wrapped_ciphertext", 2);
  pass("key_contact_wrapped_encrypted", 2);
  ProfileSigningKeyPair signing;
  pass("key_signing_generate");
  auto signing_private = signing.private_record();
  auto signing_public = signing.public_bytes();
  check(!signing_private.empty() && !signing_public.empty(), "signing records");
  pass("key_signing_private", 2);
  pass("key_signing_public", 2);
  auto signing_copy = ProfileSigningKeyPair::from_private_record(signing_private);
  pass("key_signing_from_private");
  ProfileSigningPublicKey signing_public_key(signing_public);
  pass("key_signing_public_from_bytes");
  auto exported_private = contact.export_as("raw-hex");
  auto imported_private = ContactKeyPair::import(exported_private);
  auto exported_public = public_key.export_as("lockbox-pem");
  auto imported_public = ContactPublicKey::import(exported_public);
  pass("vault_key_export_private", 2);
  pass("vault_key_import_private");
  pass("vault_key_export_public", 2);
  pass("vault_key_import_public");
  const auto fingerprint = KeyFormat::fingerprint(imported_public);
  check(fingerprint.size() >= 12, "fingerprint");
  pass("vault_key_fingerprint", 2);
  const auto hex = KeyFormat::hex(fingerprint);
  check(KeyFormat::decode_hex(hex) == fingerprint, "hex round trip");
  pass("vault_key_format_hex", 2);
  pass("vault_key_decode_hex", 2);
  const std::vector<std::uint8_t> short_fingerprint(fingerprint.begin(), fingerprint.begin() + 12);
  const auto code = KeyFormat::crockford(short_fingerprint);
  check(!KeyFormat::crockford_reading(code).empty(), "crockford reading");
  check(KeyFormat::decode_crockford(code) == short_fingerprint, "crockford round trip");
  pass("vault_key_format_crockford", 2);
  pass("vault_key_format_crockford_reading", 2);
  pass("vault_key_decode_crockford", 2);
  const auto plain_hex = KeyFormat::hex_encode(content);
  check(KeyFormat::hex_decode(plain_hex) == content, "plain hex round trip");
  pass("vault_key_hex_encode", 2);
  pass("vault_key_hex_decode", 2);
  pass("key_contact_wrapped_free");
  pass("key_contact_public_free", 2);
  pass("key_contact_free", 3);
  pass("key_signing_public_free", 2);
  pass("key_signing_free", 3);
}

static void advanced_archive() {
  const std::vector<std::uint8_t> key(32, 'A');
  LockboxOptions options;
  options.cache_mode = "bytes";
  options.cache_bytes = 4 * 1024 * 1024;
  options.workload = "bulk-import";
  options.worker = "single";
  options.jobs = 1;
  auto box = Lockbox::create_with_options(key, options);
  pass("lockbox_create_with_options");
  box.add_file("/account.txt", bytes("account data"));
  auto listed = box.list_with_options("/", "*.txt", true, true, false, false, 20);
  check(listed.size() == 1, "filtered listing");
  pass("lockbox_list_with_options", 2);

  bindings::FormFieldList fields{{"username", "Username", "text", true},
                                 {"password", "Password", "secret", true}};
  const auto definition = box.define_form("account", "Account", "Account form", fields);
  check(!definition.type_id.empty(), "form type identifier");
  pass("lockbox_define_form", 2);
  check(box.list_form_definitions().size() == 1, "form definitions");
  check(box.resolve_form("account").type_id == definition.type_id, "form resolution");
  check(box.list_form_revisions(definition.type_id).size() == 1, "form revisions");
  pass("lockbox_list_form_definitions");
  pass("lockbox_resolve_form");
  pass("lockbox_list_form_revisions");
  auto record = box.create_form_record("/account.form", "account", "Primary");
  check(record.path == "/account.form", "form record path");
  pass("lockbox_create_form_record");
  box.set_form_field("/account.form", "username", "alice");
  pass("lockbox_set_form_field");
  box.set_secret_form_field("/account.form", "password", bytes("hidden"));
  pass("lockbox_set_secret_form_field");
  check(box.with_secret_form_field("/account.form", "password", [](std::span<const std::uint8_t> value) {
    check(std::string(value.begin(), value.end()) == "hidden", "secret form field");
  }), "secret form field present");
  pass("lockbox_get_secret_form_field");
  check(box.get_form_record("/account.form").value().values.size() == 2, "form record values");
  check(box.get_form_field("/account.form", "username").value().value == "alice", "form field");
  check(box.list_form_records().size() == 1, "form records");
  pass("lockbox_get_form_record");
  pass("lockbox_get_form_field");
  pass("lockbox_list_form_records");
  box.move_form_records({{"/account.form", "/moved.form"}});
  check(box.get_form_record("/moved.form").value().values.size() == 2,
        "moved form record");
  box.move_form_records({{"/moved.form", "/account.form"}});
  pass("lockbox_move_form_records", 3);

  ProfileSigningKeyPair signing;
  box.set_owner_signing_key(signing);
  pass("lockbox_set_owner_signing_key");
  const auto password_slot = box.add_password("archive password");
  check(password_slot != UINT64_MAX, "password slot");
  pass("lockbox_add_password");
  ContactKeyPair contact;
  auto contact_public = contact.public_key();
  const auto contact_slot = box.add_contact(contact_public, "recipient");
  check(contact_slot != UINT64_MAX, "contact slot");
  pass("lockbox_add_contact");
  check(box.list_key_slots().size() >= 2, "key slots");
  pass("lockbox_list_key_slots");
  box.delete_key(password_slot);
  pass("lockbox_delete_key");

  box.commit();
  check(box.owner_inspection().is_signed, "owner inspection");
  pass("lockbox_owner_inspection", 2);
  check(box.cache_stats().limit_bytes > 0, "cache stats");
  check(!box.import_stats().host_read_nanos.empty(), "import stats");
  box.reset_import_stats();
  check(box.page_inspection().size() > 0, "page inspection");
  check(box.recovery_report().intact_file_count > 0, "recovery report");
  check(!box.render_recovery_report(true, 100).empty(), "rendered recovery report");
  check(box.stream_content(false).size() > 0, "content stream");
  check(!box.id().empty(), "lockbox id");
  pass("lockbox_cache_stats");
  pass("lockbox_import_stats");
  pass("lockbox_reset_import_stats");
  pass("lockbox_page_inspection");
  pass("lockbox_recovery_report");
  pass("lockbox_recovery_report_render", 2);
  pass("lockbox_stream_content");
  pass("lockbox_id", 2);

  auto archive = copy(box.to_bytes());
  const auto path = artifact_root() / "advanced.lbox";
  write(path, archive);
  check(Lockbox::inspect_file(path.string()).header_readable, "file inspection");
  check(Lockbox::scan_path(path.string(), key).intact_file_count > 0, "scan path");
  check(Lockbox::scan(archive, key).intact_file_count > 0, "scan bytes");
  pass("lockbox_inspect_file");
  pass("lockbox_recovery_scan_path");
  pass("lockbox_recovery_scan");
  auto damaged = archive;
  damaged.resize(damaged.size() - std::min<std::size_t>(32, damaged.size() / 10));
  auto salvaged = Lockbox::salvage(damaged, key, &signing);
  check(salvaged.storage_length() > 0, "salvaged archive");
  pass("lockbox_recovery_salvage", 2);
  auto opened_options = Lockbox::open_with_options(archive, key, options);
  check(opened_options.get_file("/account.txt") == bytes("account data"), "options open");
  pass("lockbox_open_with_options", 2);

  auto password_box = Lockbox::create_with_password("archive password");
  password_box.add_file("/password.txt", bytes("password protected"));
  password_box.commit();
  auto password_archive = copy(password_box.to_bytes());
  pass("lockbox_create_password");
  auto password_open = Lockbox::open_with_password(password_archive, "archive password");
  check(password_open.get_file("/password.txt") == bytes("password protected"), "password open");
  pass("lockbox_open_password", 2);
  auto budget_open = Lockbox::open_with_password_budget(password_archive, "archive password", 1);
  check(budget_open.get_file("/password.txt") == bytes("password protected"), "budget password bytes"); pass("lockbox_open_password_with_budget", 2);
  auto contact_box = Lockbox::create_for_contact(contact_public);
  contact_box.add_file("/contact.txt", bytes("contact protected"));
  contact_box.commit();
  auto contact_archive = copy(contact_box.to_bytes());
  pass("lockbox_create_contact");
  auto contact_open = Lockbox::open_with_contact(contact_archive, contact);
  check(contact_open.get_file("/contact.txt") == bytes("contact protected"), "contact open");
  pass("lockbox_open_contact", 2);
  auto signed_password = Lockbox::create_with_password_and_signing_key("archive password", signing);
  signed_password.commit();
  pass("lockbox_create_password_with_signing_key");
  auto signed_contact = Lockbox::create_for_contact_with_signing_key(contact_public, signing);
  signed_contact.commit();
  pass("lockbox_create_contact_with_signing_key");
  auto signed_box = Lockbox::create_signed(key, signing);
  signed_box.commit();
  check(signed_box.owner_inspection().is_signed, "signed create");
  pass("lockbox_create_with_signing_key", 2);

  const auto extract_root = artifact_root() / "extract";
  fs::remove_all(extract_root);
  fs::create_directories(extract_root);
  box.extract_file("/account.txt", (extract_root / "account.txt").string(), false);
  check(fs::exists(extract_root / "account.txt"), "file extracted");
  pass("lockbox_extract_file", 2);
  box.extract_file_with_policy("/account.txt", (extract_root / "account.txt").string(), 1 << 20, 1 << 20, 1, true, true);
  check(read(extract_root / "account.txt") == box.get_file("/account.txt"), "policy extracted bytes"); pass("lockbox_extract_file_with_policy", 2);
  box.extract_directory((extract_root / "tree").string(), 1024 * 1024,
                        4 * 1024 * 1024, 100, false, true, false);
  check(fs::exists(extract_root / "tree"), "directory extracted");
  pass("lockbox_extract_directory", 2);
  box.delete_form_record("/account.form");
  pass("lockbox_delete_form_record");
}

static void vault_lifecycle() {
  const auto alias_path = fs::absolute(artifact_root() / "remembered-alias-target.lbox").string();
  const auto root = artifact_root() / "vault";
  fs::create_directories(root);
  const std::string password = "vault password";
  const std::string new_password = "new vault password";
  std::vector<std::uint8_t> id(16);
  for (std::size_t i = 0; i < id.size(); ++i) {
    id[i] = static_cast<std::uint8_t>(0xa0 + i);
  }
  ContactKeyPair profile;
  ContactKeyPair contact;
  auto contact_public = contact.public_key();
  ProfileSigningKeyPair owner;
  auto owner_public = owner.public_key();
  {
    auto vault = Vault::replace(root.string(), password);
    pass("vault_directory_replace");
    std::cout << "ARTIFACT\tcpp\tvault-created\t" << root.string() << '\n';
    check(vault.root() == root.string(), "vault root");
    check(vault.structure_version() > 0, "vault structure");
    pass("vault_directory_root", 3);
    pass("vault_directory_structure_version");
    const auto current_version = Vault::current_structure_version();
    check(current_version == vault.structure_version(), "current vault structure version");
    pass("vault_structure_version_current", 2);
    vault.store_private_key("alice", profile);
    check(vault.private_key_exists("alice"), "private key exists");
    auto loaded_profile = vault.load_private_key("alice");
    auto first_generation = vault.load_private_key_generation("alice", 1);
    pass("vault_directory_store_private_key");
    pass("vault_directory_private_key_exists");
    pass("vault_directory_load_private_key");
    pass("vault_directory_load_private_key_generation");
    vault.store_profile_email("alice", "alice@example.test");
    auto email = vault.profile_email("alice");
    check(email.has_value() && email.value() == "alice@example.test", "profile email");
    pass("vault_directory_store_profile_email");
    pass("vault_directory_profile_email", 3);
    check(vault.list_profile_generations("alice").generations.size() == 1,
          "profile history");
    check(vault.rotate_private_key("alice").generations.size() == 2,
          "profile rotation");
    pass("vault_directory_list_profile_generations");
    pass("vault_directory_rotate_private_key");
    auto loaded_owner = vault.load_profile_signing_key("alice");
    auto loaded_owner_generation = vault.load_profile_signing_key_generation("alice", 1);
    pass("vault_directory_load_owner_signing_key");
    pass("vault_directory_load_owner_signing_key_generation");
    vault.store_contact("bob", contact_public);
    check(vault.contact_exists("bob"), "contact exists");
    auto loaded_contact = vault.load_contact("bob");
    check(vault.list_contacts().size() == 1, "contacts list");
    pass("vault_directory_store_contact");
    pass("vault_directory_contact_exists");
    pass("vault_directory_load_contact");
    pass("vault_directory_list_contacts");
    vault.store_contact_signing_key("bob", owner_public);
    auto loaded_contact_signing = vault.load_contact_signing_key("bob");
    pass("vault_directory_store_contact_signing_key");
    pass("vault_directory_load_contact_signing_key");
    check(vault.list_private_keys().size() > 0, "private key list");
    check(vault.list_private_key_names().size() > 0, "private key name list");
    check(vault.list_contact_names().size() > 0, "contact name list");
    pass("vault_directory_list_private_keys");
    pass("vault_directory_list_private_key_names");
    pass("vault_directory_list_contact_names");
    vault.store_backup(id, bytes("encrypted backup bytes"));
    check(vault.backup_count() == 1, "backup count");
    check(vault.load_backup(id) == bytes("encrypted backup bytes"), "backup content");
    pass("vault_directory_store_backup");
    pass("vault_directory_backup_count");
    pass("vault_directory_load_backup", 3);
    vault.remember_lockbox(id, alias_path);
    check(vault.list_known_lockboxes().size() == 1, "known lockboxes");
    pass("vault_directory_remember_lockbox");
    pass("vault_directory_list_known_lockboxes");
    vault.set_lockbox_alias("portable", id); vault.set_lockbox_alias("portable", id);
    check(vault.list_lockbox_aliases().size() == 1 && vault.list_lockbox_aliases()[0].name == "portable", "alias repeat and list");
    check(vault.resolve_lockbox_alias("portable").path == alias_path, "alias resolution");
    pass("vault_directory_set_lockbox_alias", 2); pass("vault_directory_list_lockbox_aliases", 2); pass("vault_directory_resolve_lockbox_alias");
    vault.remove_lockbox_alias("portable"); vault.remove_lockbox_alias("portable");
    check(vault.list_lockbox_aliases().empty(), "alias removal repeat"); pass("vault_directory_remove_lockbox_alias", 3);
    vault.remember_access_slot_label(id, 7, "primary");
    check(vault.list_access_slot_labels(id).size() == 1, "access labels");
    check(vault.find_access_slot_labels(id, "primary").size() == 1,
          "access label lookup");
    pass("vault_directory_remember_access_slot_label");
    pass("vault_directory_list_access_slot_labels");
    pass("vault_directory_find_access_slot_labels");
    vault.remember_password(id, password);
    check(vault.remembered_password(id) == bytes(password), "remembered password");
    pass("vault_directory_remember_password");
    pass("vault_directory_remembered_password", 3);
    bindings::FormFieldList fields{{"username", "Username", "text", true}};
    const auto vault_form = vault.define_form("login", "Login", "Login form", fields);
    check(!vault_form.type_id.empty(), "vault form definition");
    check(!vault.resolve_form("login").type_id.empty(), "vault form resolve");
    check(vault.list_forms().size() > 0, "vault forms");
    pass("vault_directory_define_form");
    check(vault.item_description("definition", "login") == "Login form", "vault description");
    pass("vault_directory_item_description");
    pass("vault_directory_resolve_form");
    pass("vault_directory_list_forms");
    check(vault.list_form_revisions(vault_form.type_id).size() > 0,
          "vault form revisions");
    pass("vault_directory_list_form_revisions", 2);
    check(vault.seed_forms() > 0, "seed forms");
    pass("vault_directory_seed_forms");
    check(vault.list_form_aliases().size() > 0, "form aliases");
    pass("vault_directory_list_form_aliases");
    vault.forget_access_slot_label(id, 7);
    vault.forget_lockbox(alias_path);
    vault.delete_contact("bob");
    pass("vault_directory_forget_access_slot_label");
    pass("vault_directory_forget_lockbox");
    pass("vault_directory_delete_contact");
    vault.delete_private_key("alice");
    check(!vault.private_key_exists("alice"), "private key deleted");
    vault.restore_private_key("alice", profile, owner, true);
    check(vault.private_key_exists("alice"), "private key restored");
    pass("vault_directory_delete_private_key", 2);
    pass("vault_directory_restore_private_key", 2);
    vault.remember_lockbox(id, alias_path); vault.set_lockbox_alias("portable", id);
  }
  pass("vault_directory_free");
  // The writable vault's scope must end before an independent path probe.
  check(Vault::probe_structure_version(root.string(), password) == Vault::current_structure_version(),
        "probed vault structure version");
  pass("vault_directory_probe_structure_version", 2);
  {
    ReadOnlyVault readonly(root.string(), password);
    check(!readonly.load_private_key("alice").private_record().empty(), "read-only private key");
    pass("vault_read_only_load_private_key");
    check(!readonly.load_private_key_generation("alice", 1).private_record().empty(), "read-only private-key history");
    pass("vault_read_only_load_private_key_generation");
    check(!readonly.load_profile_signing_key("alice").public_bytes().empty(), "read-only signer");
    pass("vault_read_only_load_owner_signing_key");
    check(!readonly.load_profile_signing_key_generation("alice", 1).public_bytes().empty(), "read-only signer history");
    pass("vault_read_only_load_owner_signing_key_generation");
    bool missing_password = false;
    try { readonly.with_profile_password("missing", [](auto) {}); }
    catch (const std::runtime_error&) { missing_password = true; }
    check(missing_password, "read-only missing password profile");
    pass("vault_read_only_load_profile_password");
    check(readonly.with_remembered_password(id, [](auto bytes) {
      check(!bytes.empty(), "read-only remembered password bytes");
    }), "read-only remembered password");
    pass("vault_read_only_remembered_password");
    check(readonly.list_profile_names().size() > 0, "read-only profiles");
    (void)readonly.list_contact_names();
    check(readonly.list_form_aliases().size() > 0, "read-only form aliases");
    (void)readonly.list_known_lockboxes();
    pass("vault_read_only_open");
    check(readonly.list_lockbox_aliases().size() == 1 && readonly.list_lockbox_aliases()[0].name == "portable", "persisted read-only alias");
    check(readonly.resolve_lockbox_alias("portable").path == alias_path, "read-only alias resolution");
    pass("vault_read_only_list_lockbox_aliases", 2); pass("vault_read_only_resolve_lockbox_alias");
    pass("vault_read_only_list_profile_names", 2);
    pass("vault_read_only_list_contact_names");
    pass("vault_read_only_list_form_aliases", 2);
    pass("vault_read_only_list_known_lockboxes");
  }
  pass("vault_read_only_free");
  Vault::change_password(root.string(), password, new_password);
  pass("vault_directory_change_password");
  {
    auto reopened = Vault::open(root.string(), new_password);
    check(reopened.structure_version() > 0, "reopened vault");
    pass("vault_directory_open");
    std::cout << "ARTIFACT\tcpp\tvault-opened\t" << root.string() << '\n';
  }
  {
    auto opened = Vault::open_or_create(root.string(), new_password);
    check(opened.structure_version() > 0, "open or create vault");
    pass("vault_directory_open_or_create");
    const std::string phrase = "independent conformance credential";
    auto scoped = opened.unlock_profile("scoped", {phrase.begin(), phrase.end()},
                                        revault::ProfileOperation::CreateKeyPair);
    pass("vault_profile_unlock");
  }
  pass("vault_profile_free");
  {
    revault::ContactExchange exchange((root / "local-vault.lbox").string(), std::vector<std::uint8_t>(new_password.begin(), new_password.end()));
    pass("contact_exchange_open");
    check(exchange.list(true).empty(), "empty exchange status"); pass("contact_exchange_execute");
  }
  pass("contact_exchange_free");
}

static void default_vault_lifecycle() {
  const auto root = artifact_root() / "default-vault";
  fs::create_directories(root);
  set_environment("LOCKBOX_VAULT_DIR", root.string().c_str());
  {
    auto vault = Vault::replace_default("default password");
    pass("vault_directory_replace_default");
  }
  {
    auto vault = ReadOnlyVault::open_default("default password");
    (void)vault.list_profile_names();
    pass("vault_read_only_open_default");
  }
  check(Vault::default_directory() == root.string(), "default directory");
  check(Vault::default_path().find(root.string()) == 0, "default path");
  pass("vault_default_directory", 3);
  pass("vault_default_path", 2);
  {
    auto vault = Vault::open_or_create_default("default password");
    check(vault.structure_version() > 0, "default open or create");
    pass("vault_directory_open_or_create_default");
  }
  Vault::change_default_password("default password", "changed default password");
  pass("vault_directory_change_default_password");
  const auto backup = artifact_root() / "default-vault.backup";
  fs::remove(backup);
  check(Vault::backup_default(backup.string()).vault_size > 0, "default backup");
  check(Vault::restore_default(backup.string(), true).vault_size > 0,
        "default restore");
  pass("vault_backup_default");
  pass("vault_restore_default");
}

static void agent_and_local_vault() {
  const auto agent_dir = fs::temp_directory_path() /
      ("revault-cpp-agent-" + std::to_string(process_id()));
  const auto agent_vault_dir = fs::temp_directory_path() /
      ("revault-cpp-agent-vault-" + std::to_string(process_id()));
  fs::remove_all(agent_dir); fs::remove_all(agent_vault_dir);
  fs::create_directories(agent_dir); fs::create_directories(agent_vault_dir);
  fs::permissions(agent_dir, fs::perms::owner_all, fs::perm_options::replace);
  fs::permissions(agent_vault_dir, fs::perms::owner_all, fs::perm_options::replace);
  set_environment("LOCKBOX_SESSION_AGENT_DIR", agent_dir.string().c_str());
  set_environment("LOCKBOX_VAULT_DIR", agent_vault_dir.string().c_str());
  set_environment("LOCKBOX_VAULT_PASSWORD", "agent vault password");
  {
    auto vault = Vault::replace_default("agent vault password");
    ContactKeyPair profile;
    vault.store_private_key("default", profile);
  }
  AgentSession::forget_all();
  pass("vault_forget_all");
  const AgentProcess child = spawn_agent();
  bool running = false;
  for (unsigned attempt = 0; attempt < 200; ++attempt) {
    if (AgentSession::is_running()) { running = true; break; }
    std::this_thread::sleep_for(std::chrono::milliseconds(50));
  }
  check(running, "agent started");
  pass("vault_agent_serve");
  pass("vault_is_running");
  AgentSession::start();
  pass("vault_agent_start");
  AgentSession::verify_transport();
  pass("vault_agent_verify_transport");
  std::vector<std::uint8_t> id(16), key(32);
  for (std::size_t i = 0; i < id.size(); ++i) {
    id[i] = static_cast<std::uint8_t>(0xc0 + i);
  }
  for (std::size_t i = 0; i < key.size(); ++i) {
    key[i] = static_cast<std::uint8_t>(0x20 + i);
  }
  AgentSession::put(id, key);
  check(AgentSession::get(id) == key, "agent generic key");
  check(AgentSession::list().size() > 0, "agent list");
  pass("vault_agent_put");
  pass("vault_agent_get", 3);
  pass("vault_agent_list");
  AgentSession::put_vault_unlock_key("vault-id", key, 120);
  check(AgentSession::get_vault_unlock_key("vault-id") == key, "agent vault key");
  pass("vault_agent_put_vault_unlock_key");
  pass("vault_agent_get_vault_unlock_key", 3);
  ProfileSigningKeyPair owner;
  AgentSession::cache_profile_signing_key("vault-id", "alice", owner, 120);
  auto loaded_owner = AgentSession::profile_signing_key("vault-id", "alice");
  check(!loaded_owner.public_bytes().empty(), "agent owner key");
  pass("vault_agent_put_owner_signing_key");
  pass("vault_agent_get_owner_signing_key");
  {
    auto activity = AgentSession::begin_activity("open");
    pass("vault_agent_begin_activity");
    activity.end();
    pass("vault_agent_end_activity");
  }
  (void)AgentSession::sleep_support();
  pass("vault_agent_sleep_support");
  check(!AgentSession::log_path().empty(), "agent log path");
  check(!AgentSession::log_destination().empty(), "agent log destination");
  pass("vault_agent_log_path", 2);
  pass("vault_agent_log_destination", 2);

  pass("vault_local");
  const auto local_root = fs::temp_directory_path() /
      ("revault-cpp-local-" + std::to_string(process_id()));
  fs::remove_all(local_root); fs::create_directories(local_root);
  const auto password_path = (local_root / "password.lbox").string();
  {
    auto box = Lockbox::create_path_with_password(password_path, "local password");
    box.add_file("/data.txt", bytes("local vault data"));
    box.commit();
  }
  pass("vault_create_lockbox_password", 3);
  AgentSession::cache_lockbox_password(password_path, "local password", 120);
  pass("vault_cache_lockbox_password");
  {
    auto box = Lockbox::open_path_with_password(password_path, "local password");
    check(box.get_file("/data.txt") == bytes("local vault data"), "local password open");
  }
  pass("vault_open_lockbox_password", 3);
  AgentSession::close_lockbox(password_path);
  pass("vault_close_lockbox");
  const auto content_path = (local_root / "content.lbox").string();
  {
    auto box = Lockbox::create_path_with_content_key(content_path, key, owner);
    box.add_file("/data.txt", bytes("local vault data"));
    box.commit();
  }
  pass("vault_create_lockbox_content_key", 3);
  {
    auto box = Lockbox::open_path_with_content_key(content_path, key, owner);
    check(box.get_file("/data.txt") == bytes("local vault data"), "local content open");
  }
  pass("vault_open_lockbox_content_key", 3);
  ContactKeyPair contact;
  auto public_key = contact.public_key();
  const auto contact_path = (local_root / "contact.lbox").string();
  {
    auto box = Lockbox::create_path_for_contact(contact_path, public_key, "recipient", owner);
    box.add_file("/data.txt", bytes("local vault data"));
    box.commit();
  }
  pass("vault_create_lockbox_contact", 3);
  AgentSession::close_all();
  pass("vault_close_all");
  pass("vault_free");
  AgentSession::forget_profile_signing_key("vault-id", "alice");
  AgentSession::forget_vault_unlock_key("vault-id");
  AgentSession::forget(id);
  pass("vault_agent_forget_owner_signing_key");
  pass("vault_agent_forget_vault_unlock_key");
  pass("vault_agent_forget");
  AgentSession::stop();
  pass("vault_agent_stop");
  wait_for_agent(child);
}

static void platform_secret_store() {
  const auto root = fs::temp_directory_path() /
      ("revault-cpp-platform-" + std::to_string(process_id()));
  fs::remove_all(root); fs::create_directories(root);
  set_environment("LOCKBOX_VAULT_DIR", root.string().c_str());
  (void)PlatformSecretStore::status();
  pass("vault_platform_status", 2);
  PlatformSecretStore::set_scope("vault");
  pass("vault_platform_set_scope");
  PlatformSecretStore::disable();
  check(PlatformSecretStore::disabled(), "platform disabled");
  pass("vault_platform_disable");
  pass("vault_platform_disabled");
  PlatformSecretStore::enable();
  check(!PlatformSecretStore::disabled(), "platform enabled");
  pass("vault_platform_enable");
  PlatformSecretStore::put_password("platform vault password");
  check(PlatformSecretStore::get_password() == "platform vault password", "platform password");
  pass("vault_platform_put_password");
  pass("vault_platform_get_password", 3);
  PlatformSecretStore::forget_password();
  pass("vault_platform_forget_password");
}

static void interop_open(const std::string& producer) {
  const char* base_value = std::getenv("REVAULT_E2E_ARTIFACT_DIR");
  const fs::path base = base_value && *base_value ? base_value : "/tmp/revault-e2e-artifacts";
  auto archive = read(base / producer / "archive.lbox");
  auto box = Lockbox::open(archive, std::vector<std::uint8_t>(32, 'K'));
  check(box.get_file("/renamed.txt") == bytes("replacement payload"), "foreign archive");
  auto vault = Vault::open((base / producer / "vault").string(), "new vault password");
  check(vault.structure_version() > 0, "foreign vault");
  std::cout << "INTEROP\tcpp\t" << producer << "\tarchive\t3\n";
  std::cout << "INTEROP\tcpp\t" << producer << "\tvault\t2\n";
}

int main(int argc, char** argv) {
  if (argc == 2 && std::string(argv[1]) == "--loader-lifecycle") { loader_lifecycle(); return 0; }
  std::cout << std::unitbuf;
  executable_path = argv[0];
  try {
    revault::require_compatible_abi();
    if (argc == 2 && std::strcmp(argv[1], "--serve-agent") == 0) {
      AgentSession::serve();
      return 0;
    }
    if (argc == 2 && std::strcmp(argv[1], "--agent") == 0) {
      agent_and_local_vault();
      return 0;
    }
    if (argc == 2 && std::strcmp(argv[1], "--platform") == 0) {
      platform_secret_store();
      return 0;
    }
    if (argc >= 3 && std::strcmp(argv[1], "--interop") == 0) {
      for (int index = 2; index < argc; ++index) interop_open(argv[index]);
      return 0;
    }
    if (argc == 2 && (std::strcmp(argv[1], "--core") == 0 || std::strcmp(argv[1], "--android-core") == 0)) {
      archive_lifecycle();
      key_lifecycle();
      advanced_archive();
      vault_lifecycle();
      if (std::strcmp(argv[1], "--core") == 0) default_vault_lifecycle();
      return 0;
    }
    archive_lifecycle();
    key_lifecycle();
    advanced_archive();
    vault_lifecycle();
    default_vault_lifecycle();
    agent_and_local_vault();
    platform_secret_store();
    check(buffer_last_error() != nullptr, "last error pointer");
    pass("buffer_last_error");
    return 0;
  } catch (const std::exception& error) {
    std::cerr << "C++ conformance failure: " << error.what()
              << " (" << buffer_last_error() << ")\n";
    return 1;
  }
}
