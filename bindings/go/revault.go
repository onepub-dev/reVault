// Package revault encrypts files, credentials, keys, and typed records in
// portable lockboxes and manages local vault metadata through the reVault ABI.
package revault

/*
#cgo LDFLAGS: -lrevault_api
#include "../../rust/revault_bindings/revault_api.h"
*/
import "C"

import (
	"encoding/json"
	"fmt"
	"unsafe"
)

// Revault is the process-local native runtime entry point. Loading the
// runtime does not open a vault or lockbox; use OpenVault/CreateVault for
// persistent metadata and Open/Create for portable archives.
type Revault struct{}

// Load verifies that the installed carrier can be reached. Go's cgo loader
// resolves librevault_api through the package's normal linker/runtime search
// path; callers must not set a runtime library override.
func Load() (*Revault, error) {
	if C.api_abi_version() != 3 {
		return nil, &NativeError{Message: "revault-api native ABI mismatch; expected 3"}
	}
	return &Revault{}, nil
}

// NativeError is a structured native failure returned by facade operations.
// Message is stable diagnostic text; Details may contain operation/category
// fields when the native runtime supplied them.
type NativeError struct {
	Message string
	Details *ErrorDetails
}

// Error implements error and returns the native diagnostic message.
func (e *NativeError) Error() string { return e.Message }

// CacheMode controls decoded-page cache storage.
type CacheMode string

const (
	CacheModeBytes CacheMode = "bytes"
	CacheModePages CacheMode = "pages"
)

// WorkloadProfile tunes I/O for the expected workload.
type WorkloadProfile string

const (
	WorkloadInteractive WorkloadProfile = "interactive"
	WorkloadBulkImport  WorkloadProfile = "bulk-import"
)

// WorkerPolicy selects native worker scheduling.
type WorkerPolicy string

const (
	WorkerAuto   WorkerPolicy = "auto"
	WorkerSingle WorkerPolicy = "single"
)

// AgentActivityKind identifies the selected agent operation.
type AgentActivityKind string

const (
	AgentActivityLockbox AgentActivityKind = "lockbox"
	AgentActivityForm    AgentActivityKind = "form"
	AgentActivityKey     AgentActivityKind = "key"
)

// Validate checks closed native policy values before crossing the ABI.
func (o LockboxOptions) Validate() error {
	if CacheMode(o.CacheMode) != CacheModeBytes && CacheMode(o.CacheMode) != CacheModePages {
		return fmt.Errorf("invalid cache mode %q", o.CacheMode)
	}
	if WorkloadProfile(o.Workload) != WorkloadInteractive && WorkloadProfile(o.Workload) != WorkloadBulkImport {
		return fmt.Errorf("invalid workload profile %q", o.Workload)
	}
	if WorkerPolicy(o.Worker) != WorkerAuto && WorkerPolicy(o.Worker) != WorkerSingle {
		return fmt.Errorf("invalid worker policy %q", o.Worker)
	}
	return nil
}

// NewLockboxOptions creates options from closed, typed policies.
func NewLockboxOptions(cacheMode CacheMode, cacheBytes uint64, workload WorkloadProfile, worker WorkerPolicy, jobs uint) LockboxOptions {
	return LockboxOptions{CacheMode: string(cacheMode), CacheBytes: cacheBytes, Workload: string(workload), Worker: string(worker), Jobs: jobs}
}

func init() {
	if C.api_abi_version() != 3 {
		panic("revault-api native ABI mismatch; expected 3")
	}
}

func lastError() error { return &NativeError{Message: LastError()} }

// LastError returns the diagnostic from the most recent failed native call on this thread.
func LastError() string { return C.GoString(C.buffer_last_error()) }

// LastErrorDetails returns structured diagnostics for the most recent native failure.
func LastErrorDetails() (*ErrorDetails, error) {
	return decodeResult(C.buffer_last_error_details(), decodeErrorDetails)
}

// LockboxFormatVersion returns or performs lockbox format version.
func LockboxFormatVersion() uint16 { return uint16(C.lockbox_format_version()) }

// ProbeLockboxFormatVersion determines lockbox format version without fully opening it.
func ProbeLockboxFormatVersion(value []byte) uint16 {
	return uint16(C.lockbox_probe_format_version(bytePointer(value), C.size_t(len(value))))
}

// CurrentVaultStructureVersion returns or performs current vault structure version.
func CurrentVaultStructureVersion() uint32 { return uint32(C.vault_structure_version_current()) }

// ProbeVaultStructureVersion determines vault structure version without fully opening it.
func ProbeVaultStructureVersion(root string, password []byte) uint32 {
	return uint32(C.vault_directory_probe_structure_version(charPointer(root), C.size_t(len(root)), bytePointer(password), C.size_t(len(password))))
}
func charPointer(value string) *C.char {
	if value == "" {
		return nil
	}
	return (*C.char)(unsafe.Pointer(unsafe.StringData(value)))
}
func bytePointer(value []byte) *C.uint8_t {
	if len(value) == 0 {
		return nil
	}
	return (*C.uint8_t)(unsafe.Pointer(unsafe.SliceData(value)))
}
func takeBuffer(value C.RevaultBuffer) ([]byte, error) {
	if value.ptr == nil {
		return nil, lastError()
	}
	result := C.GoBytes(unsafe.Pointer(value.ptr), C.int(value.len))
	C.buffer_free(value)
	return result, nil
}
func takeString(value C.RevaultBuffer) (string, error) {
	result, err := takeBuffer(value)
	return string(result), err
}
func decodeResult[T any](value C.RevaultBuffer, decode func([]byte) T) (T, error) {
	var zero T
	bytes, err := takeBuffer(value)
	if err != nil {
		return zero, err
	}
	return decode(bytes), nil
}
func require(ok bool) error {
	if !ok {
		return lastError()
	}
	return nil
}

// withSecret limits plaintext lifetime to callback and clears the Go copy on return.
func withSecret(get func(*unsafe.Pointer) bool, callback func([]byte) error) error {
	var handle unsafe.Pointer
	if !get(&handle) {
		return lastError()
	}
	if handle == nil {
		return nil
	}
	defer C.secret_free(handle)
	var length C.size_t
	if !bool(C.secret_len(handle, &length)) {
		return lastError()
	}
	secret := make([]byte, int(length))
	defer clear(secret)
	if !bool(C.secret_copy(handle, bytePointer(secret), length)) {
		return lastError()
	}
	return callback(secret)
}

// ContactPublicKey is a recipient's shareable encryption identity, used when
// granting that recipient lockbox access and containing no private material.
type ContactPublicKey struct{ handle unsafe.Pointer }

// NewContactPublicKey returns or performs new contact public key.
func NewContactPublicKey(value []byte) (*ContactPublicKey, error) {
	h := C.key_contact_public_from_bytes(bytePointer(value), C.size_t(len(value)))
	if h == nil {
		return nil, lastError()
	}
	return &ContactPublicKey{handle: h}, nil
}

// ImportContactPublicKey imports contact public key.
func ImportContactPublicKey(value []byte) (*ContactPublicKey, error) {
	h := C.vault_key_import_public(bytePointer(value), C.size_t(len(value)))
	if h == nil {
		return nil, lastError()
	}
	return &ContactPublicKey{handle: h}, nil
}

// Close releases the native resources held by close.
func (key *ContactPublicKey) Close() {
	if key != nil && key.handle != nil {
		C.key_contact_public_free(key.handle)
		key.handle = nil
	}
}

// Export exports export.
func (key *ContactPublicKey) Export(format string) ([]byte, error) {
	return takeBuffer(C.vault_key_export_public(key.handle, charPointer(format), C.size_t(len(format))))
}

// Fingerprint returns the stable fingerprint of this key.
func (key *ContactPublicKey) Fingerprint() ([]byte, error) {
	return takeBuffer(C.vault_key_fingerprint(key.handle))
}

// Encrypt encrypts a content key for the selected contact.
func (key *ContactPublicKey) Encrypt(contentKey []byte) (*WrappedContactKey, error) {
	h := C.key_contact_encrypt(key.handle, bytePointer(contentKey), C.size_t(len(contentKey)))
	if h == nil {
		return nil, lastError()
	}
	return &WrappedContactKey{handle: h}, nil
}

// WrappedContactKey is a content key encrypted for one contact and recoverable
// only by the matching ContactKeyPair.
type WrappedContactKey struct{ handle unsafe.Pointer }

// Close releases the native resources held by close.
func (key *WrappedContactKey) Close() {
	if key != nil && key.handle != nil {
		C.key_contact_wrapped_free(key.handle)
		key.handle = nil
	}
}

// PublicBytes returns or performs public bytes.
func (key *WrappedContactKey) PublicBytes() ([]byte, error) {
	return takeBuffer(C.key_contact_wrapped_public(key.handle))
}

// Ciphertext returns or performs ciphertext.
func (key *WrappedContactKey) Ciphertext() ([]byte, error) {
	return takeBuffer(C.key_contact_wrapped_ciphertext(key.handle))
}

// EncryptedBytes returns or performs encrypted bytes.
func (key *WrappedContactKey) EncryptedBytes() ([]byte, error) {
	return takeBuffer(C.key_contact_wrapped_encrypted(key.handle))
}

// ContactKeyPair is a profile's contact-encryption identity. Distribute its
// public half and retain it to decrypt content keys addressed to the profile.
type ContactKeyPair struct{ handle unsafe.Pointer }

// GenerateContactKeyPair generates contact key pair.
func GenerateContactKeyPair() (*ContactKeyPair, error) {
	h := C.key_contact_generate()
	if h == nil {
		return nil, lastError()
	}
	return &ContactKeyPair{handle: h}, nil
}

// ContactKeyPairFromPrivate returns or performs contact key pair from private.
func ContactKeyPairFromPrivate(value []byte) (*ContactKeyPair, error) {
	h := C.key_contact_from_private(bytePointer(value), C.size_t(len(value)))
	if h == nil {
		return nil, lastError()
	}
	return &ContactKeyPair{handle: h}, nil
}

// ImportContactKeyPair imports contact key pair.
func ImportContactKeyPair(value []byte) (*ContactKeyPair, error) {
	h := C.vault_key_import_private(bytePointer(value), C.size_t(len(value)))
	if h == nil {
		return nil, lastError()
	}
	return &ContactKeyPair{handle: h}, nil
}

// Close releases the native resources held by close.
func (key *ContactKeyPair) Close() {
	if key != nil && key.handle != nil {
		C.key_contact_free(key.handle)
		key.handle = nil
	}
}

// PublicBytes returns or performs public bytes.
func (key *ContactKeyPair) PublicBytes() ([]byte, error) {
	return takeBuffer(C.key_contact_public(key.handle))
}

// PrivateRecord returns or performs private record.
func (key *ContactKeyPair) PrivateRecord() ([]byte, error) {
	return takeBuffer(C.key_contact_private(key.handle))
}

// PublicKey returns or performs public key.
func (key *ContactKeyPair) PublicKey() (*ContactPublicKey, error) {
	value, err := key.PublicBytes()
	if err != nil {
		return nil, err
	}
	return NewContactPublicKey(value)
}

// Export exports export.
func (key *ContactKeyPair) Export(format string) ([]byte, error) {
	return takeBuffer(C.vault_key_export_private(key.handle, charPointer(format), C.size_t(len(format))))
}

// Decrypt decrypts a wrapped content key for this contact.
func (key *ContactKeyPair) Decrypt(wrapped *WrappedContactKey) ([]byte, error) {
	return takeBuffer(C.key_contact_decrypt(key.handle, wrapped.handle))
}

// ProfileSigningPublicKey is the public identity readers use to verify
// owner-authorized lockbox revisions.
type ProfileSigningPublicKey struct{ handle unsafe.Pointer }

// NewSigningPublicKey returns or performs new signing public key.
func NewProfileSigningPublicKey(value []byte) (*ProfileSigningPublicKey, error) {
	h := C.key_signing_public_from_bytes(bytePointer(value), C.size_t(len(value)))
	if h == nil {
		return nil, lastError()
	}
	return &ProfileSigningPublicKey{handle: h}, nil
}

// Close releases the native resources held by close.
func (key *ProfileSigningPublicKey) Close() {
	if key != nil && key.handle != nil {
		C.key_signing_public_free(key.handle)
		key.handle = nil
	}
}

// ProfileSigningKeyPair is a profile signing identity, supplied when creating
// or committing a mutable lockbox so readers can authenticate its revisions.
type ProfileSigningKeyPair struct{ handle unsafe.Pointer }

// GenerateProfileSigningKeyPair generates a signing identity for a Vault Profile.
func GenerateProfileSigningKeyPair() (*ProfileSigningKeyPair, error) {
	h := C.key_signing_generate()
	if h == nil {
		return nil, lastError()
	}
	return &ProfileSigningKeyPair{handle: h}, nil
}

// SigningKeyPairFromPrivate returns or performs signing key pair from private.
func ProfileSigningKeyPairFromPrivate(value []byte) (*ProfileSigningKeyPair, error) {
	h := C.key_signing_from_private(bytePointer(value), C.size_t(len(value)))
	if h == nil {
		return nil, lastError()
	}
	return &ProfileSigningKeyPair{handle: h}, nil
}

// Close releases the native resources held by close.
func (key *ProfileSigningKeyPair) Close() {
	if key != nil && key.handle != nil {
		C.key_signing_free(key.handle)
		key.handle = nil
	}
}

// PublicBytes returns or performs public bytes.
func (key *ProfileSigningKeyPair) PublicBytes() ([]byte, error) {
	return takeBuffer(C.key_signing_public(key.handle))
}

// PrivateRecord returns or performs private record.
func (key *ProfileSigningKeyPair) PrivateRecord() ([]byte, error) {
	return takeBuffer(C.key_signing_private(key.handle))
}

// PublicKey returns or performs public key.
func (key *ProfileSigningKeyPair) PublicKey() (*ProfileSigningPublicKey, error) {
	value, err := key.PublicBytes()
	if err != nil {
		return nil, err
	}
	return NewProfileSigningPublicKey(value)
}

// LockboxOptions controls memory and CPU behavior when creating or opening a
// Lockbox. Its default values suit interactive applications.
type LockboxOptions struct {
	// CacheMode selects the cache strategy, such as "bytes".
	CacheMode string
	// CacheBytes limits the cache capacity in bytes.
	CacheBytes uint64
	// Workload selects a workload profile, such as "interactive".
	Workload string
	// Worker selects the worker policy, such as "auto".
	Worker string
	// Jobs sets the worker count; zero lets the library select it.
	Jobs uint
}

// DefaultLockboxOptions returns the recommended interactive runtime defaults.
func DefaultLockboxOptions() LockboxOptions {
	return LockboxOptions{CacheMode: "bytes", CacheBytes: 64 << 20, Workload: "interactive", Worker: "auto"}
}

// Lockbox is an open encrypted archive containing files, variables, secrets,
// and forms. Commit pending mutations and call Close when finished with its
// decrypted contents.
type Lockbox struct{ handle unsafe.Pointer }

func adoptLockbox(handle unsafe.Pointer) (*Lockbox, error) {
	if handle == nil {
		return nil, lastError()
	}
	return &Lockbox{handle: handle}, nil
}

// Create creates create.
func Create(key []byte) (*Lockbox, error) {
	return adoptLockbox(C.lockbox_create(bytePointer(key), C.size_t(len(key))))
}

// CreateWithOptions creates with options.
func CreateWithOptions(key []byte, options LockboxOptions) (*Lockbox, error) {
	if err := options.Validate(); err != nil {
		return nil, err
	}
	return adoptLockbox(C.lockbox_create_with_options(bytePointer(key), C.size_t(len(key)), charPointer(options.CacheMode), C.size_t(len(options.CacheMode)), C.uint64_t(options.CacheBytes), charPointer(options.Workload), C.size_t(len(options.Workload)), charPointer(options.Worker), C.size_t(len(options.Worker)), C.size_t(options.Jobs)))
}

// CreateWithPassword creates with password.
func CreateWithPassword(password []byte) (*Lockbox, error) {
	return adoptLockbox(C.lockbox_create_password(bytePointer(password), C.size_t(len(password))))
}

// CreateForContact creates for contact.
func CreateForContact(contact *ContactPublicKey) (*Lockbox, error) {
	return adoptLockbox(C.lockbox_create_contact(contact.handle))
}

// CreateWithPasswordAndSigningKey creates a password-protected lockbox whose
// first commit establishes signing as its owner.
func CreateWithPasswordAndSigningKey(password []byte, signing *ProfileSigningKeyPair) (*Lockbox, error) {
	return adoptLockbox(C.lockbox_create_password_with_signing_key(bytePointer(password), C.size_t(len(password)), signing.handle))
}

// CreateForContactWithSigningKey creates a contact-protected lockbox whose
// first commit establishes signing as its owner.
func CreateForContactWithSigningKey(contact *ContactPublicKey, signing *ProfileSigningKeyPair) (*Lockbox, error) {
	return adoptLockbox(C.lockbox_create_contact_with_signing_key(contact.handle, signing.handle))
}

// CreateSigned creates signed.
func CreateSigned(contentKey []byte, signing *ProfileSigningKeyPair) (*Lockbox, error) {
	return adoptLockbox(C.lockbox_create_with_signing_key(bytePointer(contentKey), C.size_t(len(contentKey)), signing.handle))
}

// CreateFile creates and exclusively locks a native file with caller-owned key and signer.
// Existing files require overwrite; replacement is atomic. Close releases the lock.
//
// Example: box, err := revault.CreateFile(path, key, signer, false)
// if err != nil { return err }; defer box.Close(); return box.Commit()
func CreateFile(path string, contentKey []byte, signer *ProfileSigningKeyPair, overwrite bool) (*Lockbox, error) {
	if signer == nil {
		return nil, fmt.Errorf("a signing key is required")
	}
	mode := "create"
	if overwrite {
		mode = "replace"
	}
	return lockboxFile(path, mode, "content-key", contentKey, nil, signer.handle, LockboxOptions{CacheMode: "bytes", CacheBytes: 64 << 20, Workload: "interactive", Worker: "auto"})
}

// OpenFile opens a native file with a shared lock, or exclusive write access with signer.
// Close all readers before opening a writer. The caller retains ownership of key and signer.
//
// Example: box, err := revault.OpenFile(path, key, nil)
// if err != nil { return err }; defer box.Close(); payload, err := box.GetFile("/hello")
func OpenFile(path string, contentKey []byte, signer *ProfileSigningKeyPair) (*Lockbox, error) {
	var signing unsafe.Pointer
	if signer != nil {
		signing = signer.handle
	}
	return lockboxFile(path, "open", "content-key", contentKey, nil, signing, LockboxOptions{CacheMode: "bytes", CacheBytes: 64 << 20, Workload: "interactive", Worker: "auto"})
}

// OpenUnencryptedFile opens an existing plaintext archive with a shared
// read-only lock, without a credential or Session Agent. Close the handle to
// release the lock; encrypted archives return an error.
//
// Example: box, err := revault.OpenUnencryptedFile(path)
// if err != nil { return err }; defer box.Close(); payload, err := box.GetFile("/index.html")
func OpenUnencryptedFile(path string) (*Lockbox, error) {
	return lockboxFile(path, "read", "unencrypted", nil, nil, nil, LockboxOptions{CacheMode: "bytes", CacheBytes: 64 << 20, Workload: "interactive", Worker: "auto"})
}

// OpenFileWithAccess selects shared read or exclusive write access independently of signer.
// Unsigned archives accept a nil signer for writes; signed archives require their owner key.
func OpenFileWithAccess(path string, contentKey []byte, signer *ProfileSigningKeyPair, writable bool) (*Lockbox, error) {
	var signing unsafe.Pointer
	if signer != nil {
		signing = signer.handle
	}
	mode := "read"
	if writable {
		mode = "write"
	}
	return lockboxFile(path, mode, "content-key", contentKey, nil, signing, LockboxOptions{CacheMode: "bytes", CacheBytes: 64 << 20, Workload: "interactive", Worker: "auto"})
}

// Open opens open.
// BEGIN generated file operation route
func lockboxFile(path, mode, credential string, secret []byte, contact, signer unsafe.Pointer, options LockboxOptions) (*Lockbox, error) {
	if err := options.Validate(); err != nil {
		return nil, err
	}
	return adoptLockbox(C.lockbox_file(charPointer(path), C.size_t(len(path)), charPointer(mode), C.size_t(len(mode)), charPointer(credential), C.size_t(len(credential)), bytePointer(secret), C.size_t(len(secret)), contact, signer, charPointer(options.CacheMode), C.size_t(len(options.CacheMode)), C.uint64_t(options.CacheBytes), charPointer(options.Workload), C.size_t(len(options.Workload)), charPointer(options.Worker), C.size_t(len(options.Worker)), C.size_t(options.Jobs)))
}

// Open opens serialized in-memory bytes.
// END generated file operation route
func Open(archive, key []byte) (*Lockbox, error) {
	return adoptLockbox(C.lockbox_open(bytePointer(archive), C.size_t(len(archive)), bytePointer(key), C.size_t(len(key))))
}

// OpenWithOptions opens with options.
func OpenWithOptions(archive, key []byte, options LockboxOptions) (*Lockbox, error) {
	if err := options.Validate(); err != nil {
		return nil, err
	}
	return adoptLockbox(C.lockbox_open_with_options(bytePointer(archive), C.size_t(len(archive)), bytePointer(key), C.size_t(len(key)), charPointer(options.CacheMode), C.size_t(len(options.CacheMode)), C.uint64_t(options.CacheBytes), charPointer(options.Workload), C.size_t(len(options.Workload)), charPointer(options.Worker), C.size_t(len(options.Worker)), C.size_t(options.Jobs)))
}

// OpenWithPasswordBudget sets a per-credential KDF work allowance.
func OpenWithPasswordBudget(archive, password []byte, maxDerivations uint32) (*Lockbox, error) {
	return adoptLockbox(C.lockbox_open_password_with_budget(bytePointer(archive), C.size_t(len(archive)), bytePointer(password), C.size_t(len(password)), C.uint32_t(maxDerivations)))
}

// ExtractFileWithPolicy applies limits and final permissions before publication.
func (box *Lockbox) ExtractFileWithPolicy(source, destination string, maxFileBytes, maxTotalBytes uint64, maxFiles uint, restorePermissions, overwrite bool) error {
	return require(bool(C.lockbox_extract_file_with_policy(box.handle, charPointer(source), C.size_t(len(source)), charPointer(destination), C.size_t(len(destination)), C.uint64_t(maxFileBytes), C.uint64_t(maxTotalBytes), C.size_t(maxFiles), C.bool(restorePermissions), C.bool(overwrite))))
}

// OpenWithPassword opens with password.
func OpenWithPassword(archive, password []byte) (*Lockbox, error) {
	return adoptLockbox(C.lockbox_open_password(bytePointer(archive), C.size_t(len(archive)), bytePointer(password), C.size_t(len(password))))
}

// OpenWithContact opens with contact.
func OpenWithContact(archive []byte, contact *ContactKeyPair) (*Lockbox, error) {
	return adoptLockbox(C.lockbox_open_contact(bytePointer(archive), C.size_t(len(archive)), contact.handle))
}

// Close releases the native resources held by close.
func (box *Lockbox) Close() {
	if box != nil && box.handle != nil {
		C.lockbox_free(box.handle)
		box.handle = nil
	}
}

// AddFile adds file.
func (box *Lockbox) AddFile(path string, value []byte, replace bool) error {
	return require(bool(C.lockbox_add_file(box.handle, charPointer(path), C.size_t(len(path)), bytePointer(value), C.size_t(len(value)), C.bool(replace))))
}

// AddFileWithPermissions adds file with permissions.
func (box *Lockbox) AddFileWithPermissions(path string, value []byte, permissions uint32, replace bool) error {
	return require(bool(C.lockbox_add_file_with_permissions(box.handle, charPointer(path), C.size_t(len(path)), bytePointer(value), C.size_t(len(value)), C.uint32_t(permissions), C.bool(replace))))
}

// GetFile returns file.
func (box *Lockbox) GetFile(path string) ([]byte, error) {
	return takeBuffer(C.lockbox_get_file(box.handle, charPointer(path), C.size_t(len(path))))
}

// Commit authenticates and publishes the staged changes.
func (box *Lockbox) Commit() error { return require(bool(C.lockbox_commit(box.handle))) }

// CreateDirectory creates directory.
func (box *Lockbox) CreateDirectory(path string, parents bool) error {
	return require(bool(C.lockbox_create_dir(box.handle, charPointer(path), C.size_t(len(path)), C.bool(parents))))
}

// Delete removes delete.
func (box *Lockbox) Delete(path string) error {
	return require(bool(C.lockbox_delete(box.handle, charPointer(path), C.size_t(len(path)))))
}

// RemoveDirectory removes directory.
func (box *Lockbox) RemoveDirectory(path string, recursive bool) error {
	return require(bool(C.lockbox_remove_dir(box.handle, charPointer(path), C.size_t(len(path)), C.bool(recursive))))
}

// CreateParentDirectories creates parent directories.
func (box *Lockbox) CreateParentDirectories(path string) error {
	return require(bool(C.lockbox_create_parent_dirs(box.handle, charPointer(path), C.size_t(len(path)))))
}

// Rename updates rename.
func (box *Lockbox) Rename(from, to string) error {
	return require(bool(C.lockbox_rename(box.handle, charPointer(from), C.size_t(len(from)), charPointer(to), C.size_t(len(to)))))
}

// Exists reports whether exists.
func (box *Lockbox) Exists(path string) bool {
	return bool(C.lockbox_exists(box.handle, charPointer(path), C.size_t(len(path))))
}

// IsDirectory reports whether directory.
func (box *Lockbox) IsDirectory(path string) bool {
	return bool(C.lockbox_is_dir(box.handle, charPointer(path), C.size_t(len(path))))
}

// Permissions returns or performs permissions.
func (box *Lockbox) Permissions(path string) uint32 {
	return uint32(C.lockbox_permissions(box.handle, charPointer(path), C.size_t(len(path))))
}

// SetPermissions sets permissions.
func (box *Lockbox) SetPermissions(path string, value uint32) error {
	return require(bool(C.lockbox_set_permissions(box.handle, charPointer(path), C.size_t(len(path)), C.uint32_t(value))))
}

// ReadRange returns range.
func (box *Lockbox) ReadRange(path string, offset, length uint64) ([]byte, error) {
	return takeBuffer(C.lockbox_read_range(box.handle, charPointer(path), C.size_t(len(path)), C.uint64_t(offset), C.uint64_t(length)))
}

// StorageLength returns or performs storage length.
func (box *Lockbox) StorageLength() uint64 { return uint64(C.lockbox_storage_len(box.handle)) }

// Bytes returns or performs bytes.
func (box *Lockbox) Bytes() ([]byte, error) { return takeBuffer(C.lockbox_to_bytes(box.handle)) }

// ExtractFile extracts file.
func (box *Lockbox) ExtractFile(source, destination string, replace bool) error {
	return require(bool(C.lockbox_extract_file(box.handle, charPointer(source), C.size_t(len(source)), charPointer(destination), C.size_t(len(destination)), C.bool(replace))))
}

// ExtractDirectory extracts directory.
func (box *Lockbox) ExtractDirectory(destination string, maxFileBytes, maxTotalBytes uint64, maxFiles uint, restoreSymlinks, restorePermissions, overwrite bool) error {
	return require(bool(C.lockbox_extract_directory(box.handle, charPointer(destination), C.size_t(len(destination)), C.uint64_t(maxFileBytes), C.uint64_t(maxTotalBytes), C.size_t(maxFiles), C.bool(restoreSymlinks), C.bool(restorePermissions), C.bool(overwrite))))
}

// StreamContent returns or performs stream content.
func (box *Lockbox) StreamContent(physical bool) ([]StreamChunk, error) {
	return decodeResult(C.lockbox_stream_content(box.handle, C.bool(physical)), decodeStreamChunkList)
}

// CacheStats stores stats.
func (box *Lockbox) CacheStats() (*CacheStats, error) {
	return decodeResult(C.lockbox_cache_stats(box.handle), decodeCacheStats)
}

// ImportStats imports stats.
func (box *Lockbox) ImportStats() (*ImportStats, error) {
	return decodeResult(C.lockbox_import_stats(box.handle), decodeImportStats)
}

// ResetImportStats updates import stats.
func (box *Lockbox) ResetImportStats() error {
	return require(bool(C.lockbox_reset_import_stats(box.handle)))
}

// InspectLockboxFile inspects lockbox file.
func InspectLockboxFile(path string) (*FileInspection, error) {
	return decodeResult(C.lockbox_inspect_file(charPointer(path), C.size_t(len(path))), decodeFileInspection)
}

// PageInspection returns or performs page inspection.
func (box *Lockbox) PageInspection() ([]PageInspection, error) {
	return decodeResult(C.lockbox_page_inspection(box.handle), decodePageInspectionList)
}

// RecoveryReport returns or performs recovery report.
func (box *Lockbox) RecoveryReport() (*RecoveryReport, error) {
	return decodeResult(C.lockbox_recovery_report(box.handle), decodeRecoveryReport)
}

// RenderRecoveryReport returns or performs render recovery report.
func (box *Lockbox) RenderRecoveryReport(verbose bool, maxEntries uint) (string, error) {
	return takeString(C.lockbox_recovery_report_render(box.handle, C.bool(verbose), C.size_t(maxEntries)))
}

// ScanLockboxPath scans lockbox path.
func ScanLockboxPath(path string, key []byte) (*RecoveryReport, error) {
	return decodeResult(C.lockbox_recovery_scan_path(charPointer(path), C.size_t(len(path)), bytePointer(key), C.size_t(len(key))), decodeRecoveryReport)
}

// ScanLockbox scans lockbox.
func ScanLockbox(archive, key []byte) (*RecoveryReport, error) {
	return decodeResult(C.lockbox_recovery_scan(bytePointer(archive), C.size_t(len(archive)), bytePointer(key), C.size_t(len(key))), decodeRecoveryReport)
}

// SalvageLockbox salvages lockbox.
func SalvageLockbox(archive, key []byte, signing *ProfileSigningKeyPair) (*Lockbox, error) {
	var signingHandle unsafe.Pointer
	if signing != nil {
		signingHandle = signing.handle
	}
	return adoptLockbox(C.lockbox_recovery_salvage(bytePointer(archive), C.size_t(len(archive)), bytePointer(key), C.size_t(len(key)), signingHandle))
}

// SetWorkloadProfile sets workload profile.
func (box *Lockbox) SetWorkloadProfile(profile string) error {
	return require(bool(C.lockbox_set_workload_profile(box.handle, charPointer(profile), C.size_t(len(profile)))))
}

// SetCacheLimit sets a soft cache limit (auto, disabled, or bytes).
func (box *Lockbox) SetCacheLimit(mode string, bytes uint64) error {
	return require(bool(C.lockbox_set_cache_limit(box.handle, charPointer(mode), C.size_t(len(mode)), C.uint64_t(bytes))))
}

// SetWorkerPolicy sets worker policy.
func (box *Lockbox) SetWorkerPolicy(mode string, jobs uint) error {
	return require(bool(C.lockbox_set_worker_policy(box.handle, charPointer(mode), C.size_t(len(mode)), C.size_t(jobs))))
}

// RuntimeOptions returns or performs runtime options.
func (box *Lockbox) RuntimeOptions() (*RuntimeOptions, error) {
	return decodeResult(C.lockbox_runtime_options(box.handle), decodeRuntimeOptions)
}

// List lists list.
func (box *Lockbox) List(path string, recursive bool) ([]LockboxEntry, error) {
	return decodeResult(C.lockbox_list(box.handle, charPointer(path), C.size_t(len(path)), C.bool(recursive)), decodeLockboxEntryList)
}

// ListWithOptions lists with options.
func (box *Lockbox) ListWithOptions(path, glob string, recursive, includeFiles, includeSymlinks, includeDirectories bool, limit uint) ([]LockboxEntry, error) {
	return decodeResult(C.lockbox_list_with_options(box.handle, charPointer(path), C.size_t(len(path)), charPointer(glob), C.size_t(len(glob)), C.bool(recursive), C.bool(includeFiles), C.bool(includeSymlinks), C.bool(includeDirectories), C.size_t(limit)), decodeLockboxEntryList)
}

// Stat returns metadata for the selected lockbox entry.
func (box *Lockbox) Stat(path string) (*LockboxEntry, error) {
	return decodeResult(C.lockbox_stat(box.handle, charPointer(path), C.size_t(len(path))), decodeOptionalLockboxEntry)
}

// SetVariable sets variable.
func (box *Lockbox) SetVariable(name, value string) error {
	return require(bool(C.lockbox_set_variable(box.handle, charPointer(name), C.size_t(len(name)), charPointer(value), C.size_t(len(value)))))
}

// SetSecretVariable sets secret variable.
func (box *Lockbox) SetSecretVariable(name string, value []byte) error {
	return require(bool(C.lockbox_set_secret_variable(box.handle, charPointer(name), C.size_t(len(name)), bytePointer(value), C.size_t(len(value)))))
}

// ItemDescription gets/sets/clears encrypted guidance; commit Lockbox writes.
// Field guidance belongs to the definition. Pass nil for unused field/text.
func (box *Lockbox) ItemDescription(target, reference, operation string, field, text *string) (*string, error) {
	data, err := json.Marshal(map[string]any{"target": target, "reference": reference, "operation": operation, "field": field, "text": text})
	if err != nil {
		return nil, err
	}
	request := string(data)
	return decodeResult(C.lockbox_item_description(box.handle, charPointer(request), C.size_t(len(request))), decodeOptionalString)
}

// GetVariable returns variable.
func (box *Lockbox) GetVariable(name string) (*string, error) {
	return decodeResult(C.lockbox_get_variable(box.handle, charPointer(name), C.size_t(len(name))), decodeOptionalString)
}

// Description returns the encrypted lockbox description, or nil when unset.
// For example, call SetDescription, Commit, then Description to display it.
func (box *Lockbox) Description() (*string, error) {
	return box.GetVariable("/.revault/description")
}

// SetDescription stages encrypted description text. Call Commit to publish it.
// For example: box.SetDescription("Production credentials"); box.Commit().
func (box *Lockbox) SetDescription(description string) error {
	return box.SetVariable("/.revault/description", description)
}

// ClearDescription stages removal of the encrypted description. Call Commit.
// For example: box.ClearDescription(); box.Commit().
func (box *Lockbox) ClearDescription() error {
	return box.DeleteVariable("/.revault/description")
}

// WithSecretVariable returns or performs with secret variable.
func (box *Lockbox) WithSecretVariable(name string, callback func([]byte) error) error {
	return withSecret(func(output *unsafe.Pointer) bool {
		return bool(C.lockbox_get_secret_variable(box.handle, charPointer(name), C.size_t(len(name)), output))
	}, callback)
}

// DeleteVariable removes variable.
func (box *Lockbox) DeleteVariable(name string) error {
	return require(bool(C.lockbox_delete_variable(box.handle, charPointer(name), C.size_t(len(name)))))
}

// MoveVariables updates variables.
func (box *Lockbox) MoveVariables(moves []PathMove) error {
	encoded := encodePathMoves(moves)
	return require(bool(C.lockbox_move_variables(box.handle, bytePointer(encoded), C.size_t(len(encoded)))))
}

// ListVariables lists variables.
func (box *Lockbox) ListVariables() ([]Variable, error) {
	return decodeResult(C.lockbox_list_variables(box.handle), decodeVariableList)
}

// VariableSensitivity returns or performs variable sensitivity.
func (box *Lockbox) VariableSensitivity(name string) (*string, error) {
	return decodeResult(C.lockbox_variable_sensitivity(box.handle, charPointer(name), C.size_t(len(name))), decodeOptionalString)
}

// AddSymlink adds symlink.
func (box *Lockbox) AddSymlink(path, target string, replace bool) error {
	return require(bool(C.lockbox_add_symlink(box.handle, charPointer(path), C.size_t(len(path)), charPointer(target), C.size_t(len(target)), C.bool(replace))))
}

// SymlinkTarget returns or performs symlink target.
func (box *Lockbox) SymlinkTarget(path string) (string, error) {
	return takeString(C.lockbox_get_symlink_target(box.handle, charPointer(path), C.size_t(len(path))))
}

// ID returns or performs id.
func (box *Lockbox) ID() ([]byte, error) { return takeBuffer(C.lockbox_id(box.handle)) }

// AddPassword adds password.
func (box *Lockbox) AddPassword(password []byte) (uint64, error) {
	id := uint64(C.lockbox_add_password(box.handle, bytePointer(password), C.size_t(len(password))))
	if id == ^uint64(0) {
		return 0, lastError()
	}
	return id, nil
}

// AddContact adds contact.
func (box *Lockbox) AddContact(contact *ContactPublicKey, name string) (uint64, error) {
	id := uint64(C.lockbox_add_contact(box.handle, contact.handle, charPointer(name), C.size_t(len(name))))
	if id == ^uint64(0) {
		return 0, lastError()
	}
	return id, nil
}

// DeleteKey removes key.
func (box *Lockbox) DeleteKey(id uint64) error {
	return require(bool(C.lockbox_delete_key(box.handle, C.uint64_t(id))))
}

// ListKeySlots lists key slots.
func (box *Lockbox) ListKeySlots() ([]KeySlot, error) {
	return decodeResult(C.lockbox_list_key_slots(box.handle), decodeKeySlotList)
}

// SetOwnerSigningKey sets owner signing key.
func (box *Lockbox) SetOwnerSigningKey(key *ProfileSigningKeyPair) error {
	return require(bool(C.lockbox_set_owner_signing_key(box.handle, key.handle)))
}

// OwnerInspection returns or performs owner inspection.
func (box *Lockbox) OwnerInspection() (*OwnerInspection, error) {
	return decodeResult(C.lockbox_owner_inspection(box.handle), decodeOwnerInspection)
}

// DefineForm returns or performs define form.
func (box *Lockbox) DefineForm(alias, name, description string, fields []FormField) (*FormDefinition, error) {
	encoded := encodeFormFields(fields)
	return decodeResult(C.lockbox_define_form(box.handle, charPointer(alias), C.size_t(len(alias)), charPointer(name), C.size_t(len(name)), charPointer(description), C.size_t(len(description)), bytePointer(encoded), C.size_t(len(encoded))), decodeFormDefinition)
}

// ListFormDefinitions lists form definitions.
func (box *Lockbox) ListFormDefinitions() ([]FormDefinition, error) {
	return decodeResult(C.lockbox_list_form_definitions(box.handle), decodeFormDefinitionList)
}

// ResolveForm returns or performs resolve form.
func (box *Lockbox) ResolveForm(reference string) (*FormDefinition, error) {
	return decodeResult(C.lockbox_resolve_form(box.handle, charPointer(reference), C.size_t(len(reference))), decodeFormDefinition)
}

// ListFormRevisions lists form revisions.
func (box *Lockbox) ListFormRevisions(typeID string) ([]FormDefinition, error) {
	return decodeResult(C.lockbox_list_form_revisions(box.handle, charPointer(typeID), C.size_t(len(typeID))), decodeFormDefinitionList)
}

// CreateFormRecord creates form record.
func (box *Lockbox) CreateFormRecord(path, typeReference, name string) (*FormRecord, error) {
	return decodeResult(C.lockbox_create_form_record(box.handle, charPointer(path), C.size_t(len(path)), charPointer(typeReference), C.size_t(len(typeReference)), charPointer(name), C.size_t(len(name))), decodeFormRecord)
}

// SetFormField sets form field.
func (box *Lockbox) SetFormField(path, field, value string) error {
	return require(bool(C.lockbox_set_form_field(box.handle, charPointer(path), C.size_t(len(path)), charPointer(field), C.size_t(len(field)), charPointer(value), C.size_t(len(value)))))
}

// SetSecretFormField sets secret form field.
func (box *Lockbox) SetSecretFormField(path, field string, value []byte) error {
	return require(bool(C.lockbox_set_secret_form_field(box.handle, charPointer(path), C.size_t(len(path)), charPointer(field), C.size_t(len(field)), bytePointer(value), C.size_t(len(value)))))
}

// ListFormRecords lists form records.
func (box *Lockbox) ListFormRecords() ([]FormRecord, error) {
	return decodeResult(C.lockbox_list_form_records(box.handle), decodeFormRecordList)
}

// GetFormRecord returns form record.
func (box *Lockbox) GetFormRecord(path string) (*FormRecord, error) {
	return decodeResult(C.lockbox_get_form_record(box.handle, charPointer(path), C.size_t(len(path))), decodeOptionalFormRecord)
}

// DeleteFormRecord removes form record.
func (box *Lockbox) DeleteFormRecord(path string) error {
	return require(bool(C.lockbox_delete_form_record(box.handle, charPointer(path), C.size_t(len(path)))))
}

// MoveFormRecords updates form records.
func (box *Lockbox) MoveFormRecords(moves []PathMove) error {
	encoded := encodePathMoves(moves)
	return require(bool(C.lockbox_move_form_records(box.handle, bytePointer(encoded), C.size_t(len(encoded)))))
}

// GetFormField returns form field.
func (box *Lockbox) GetFormField(path, field string) (*FormValue, error) {
	return decodeResult(C.lockbox_get_form_field(box.handle, charPointer(path), C.size_t(len(path)), charPointer(field), C.size_t(len(field))), decodeOptionalFormValue)
}

// WithSecretFormField returns or performs with secret form field.
func (box *Lockbox) WithSecretFormField(path, field string, callback func([]byte) error) error {
	return withSecret(func(output *unsafe.Pointer) bool {
		return bool(C.lockbox_get_secret_form_field(box.handle, charPointer(path), C.size_t(len(path)), charPointer(field), C.size_t(len(field)), output))
	}, callback)
}

// FormatKeyHex formats key hex.
func FormatKeyHex(value []byte) (string, error) {
	return takeString(C.vault_key_format_hex(bytePointer(value), C.size_t(len(value))))
}

// DecodeKeyHex decodes key hex.
func DecodeKeyHex(value string) ([]byte, error) {
	return takeBuffer(C.vault_key_decode_hex(charPointer(value), C.size_t(len(value))))
}

// FormatKeyCrockford formats key crockford.
func FormatKeyCrockford(value []byte) (string, error) {
	return takeString(C.vault_key_format_crockford(bytePointer(value), C.size_t(len(value))))
}

// FormatKeyCrockfordReading formats key crockford reading.
func FormatKeyCrockfordReading(value string) (string, error) {
	return takeString(C.vault_key_format_crockford_reading(charPointer(value), C.size_t(len(value))))
}

// DecodeKeyCrockford decodes key crockford.
func DecodeKeyCrockford(value string) ([]byte, error) {
	return takeBuffer(C.vault_key_decode_crockford(charPointer(value), C.size_t(len(value))))
}

// HexEncode returns or performs hex encode.
func HexEncode(value []byte) (string, error) {
	return takeString(C.vault_key_hex_encode(bytePointer(value), C.size_t(len(value))))
}

// HexDecode returns or performs hex decode.
func HexDecode(value string) ([]byte, error) {
	return takeBuffer(C.vault_key_hex_decode(charPointer(value), C.size_t(len(value))))
}

// vaultStore is password-protected storage for Profile keys, contacts,
// forms, backups, and remembered lockbox paths. Lockbox contents remain in
// their separate archive files.
type vaultStore struct{ handle unsafe.Pointer }

// Vault is the persistent encrypted local store for profiles, private keys,
// contacts, signing keys, and remembered lockbox metadata. The embedded
// implementation owns its native handle and must be closed.
type Vault struct{ *vaultStore }

// ProfileOperation selects unlock or persistent passphrase enrolment.
type ProfileOperation uint32

const (
	// ProfileUnlock selects Unlock.
	ProfileUnlock ProfileOperation = iota
	// ProfileCreateKeyPair selects CreateKeyPair.
	ProfileCreateKeyPair
	// ProfileCreatePassword selects CreatePassword.
	ProfileCreatePassword
	// ProfileProtectKeyPair selects ProtectKeyPair.
	ProfileProtectKeyPair
	// ProfileProtectPassword selects ProtectPassword.
	ProfileProtectPassword
	// ProfileDesktopApproval selects DesktopApproval.
	ProfileDesktopApproval
	// ProfileDesktopApprovalWithLabel requests approval using the supplied UTF-8 enrolment label.
	ProfileDesktopApprovalWithLabel
)

// ProtectedProfile retains local credentials for up to five minutes.
type ProtectedProfile struct{ handle unsafe.Pointer }

// UnlockProfile calls vault_profile_unlock with caller-owned UTF-8 bytes. Wipe after use.
func (v *Vault) UnlockProfile(name string, credential []byte, op ProfileOperation) (*ProtectedProfile, error) {
	h := (native{}).VaultProfileUnlock(v.handle, name, credential, uint32(op))
	if h == nil {
		return nil, lastError()
	}
	return &ProtectedProfile{h}, nil
}

// Close calls vault_profile_free without closing independent Lockbox handles.
func (p *ProtectedProfile) Close() {
	(native{}).VaultProfileFree(p.handle)
	p.handle = nil
}

func (p *ProtectedProfile) file(path, mode string, owner *ProfileSigningKeyPair) (*Lockbox, error) {
	var signer unsafe.Pointer
	if owner != nil {
		signer = owner.handle
	}
	return lockboxFile(path, mode, "protected-profile", nil, p.handle, signer, LockboxOptions{CacheMode: "bytes", CacheBytes: 64 << 20, Workload: "interactive", Worker: "auto"})
}

// CreateLockbox creates a signed file. Only password Profiles require an owner.
func (p *ProtectedProfile) CreateLockbox(path string, owner *ProfileSigningKeyPair) (*Lockbox, error) {
	return p.file(path, "create", owner)
}

// OpenLockbox opens a shared reader.
func (p *ProtectedProfile) OpenLockbox(path string) (*Lockbox, error) {
	return p.file(path, "read", nil)
}

// OpenForWrite opens an exclusive writer. Commit edits before closing.
func (p *ProtectedProfile) OpenForWrite(path string, owner *ProfileSigningKeyPair) (*Lockbox, error) {
	return p.file(path, "write", owner)
}

// OpenVault opens an existing persistent vault. It never creates or replaces
// the vault and the vaultPassphrase remains caller-owned.
func OpenVault(root string, vaultPassphrase []byte) (*Vault, error) {
	v, err := openVaultStore(root, vaultPassphrase)
	if err != nil {
		return nil, err
	}
	return &Vault{vaultStore: v}, nil
}

// OpenOrCreateVault opens an existing vault or creates one when absent.
func OpenOrCreateVault(root string, vaultPassphrase []byte) (*Vault, error) {
	v, err := openOrCreateVaultStore(root, vaultPassphrase)
	if err != nil {
		return nil, err
	}
	return &Vault{vaultStore: v}, nil
}

// ReplaceVault creates a new vault, replacing persistent data at root. This
// operation is destructive and must be selected explicitly.
func ReplaceVault(root string, vaultPassphrase []byte) (*Vault, error) {
	v, err := replaceVaultStore(root, vaultPassphrase)
	if err != nil {
		return nil, err
	}
	return &Vault{vaultStore: v}, nil
}

// CreateVault is an explicit name for destructive vault creation. It has the
// same replacement semantics as ReplaceVault and is intentionally separate
// from OpenVault.
func CreateVault(root string, vaultPassphrase []byte) (*Vault, error) {
	return ReplaceVault(root, vaultPassphrase)
}

// OpenOrCreateDefaultVault opens or creates the default persistent Vault.
func OpenOrCreateDefaultVault(vaultPassphrase []byte) (*Vault, error) {
	v, err := openOrCreateDefaultVaultStore(vaultPassphrase)
	if err != nil {
		return nil, err
	}
	return &Vault{vaultStore: v}, nil
}

// ReplaceDefaultVault destructively replaces the default persistent Vault.
func ReplaceDefaultVault(vaultPassphrase []byte) (*Vault, error) {
	v, err := replaceDefaultVaultStore(vaultPassphrase)
	if err != nil {
		return nil, err
	}
	return &Vault{vaultStore: v}, nil
}

// ChangeDefaultVaultPassword updates the default Vault passphrase.
func ChangeDefaultVaultPassword(oldPassphrase, newPassphrase []byte) error {
	return changeDefaultVaultPassword(oldPassphrase, newPassphrase)
}

// OpenVault opens the default persistent vault using platform credentials.
func (r *Revault) OpenVault(vaultPassphrase []byte) (*Vault, error) {
	root, err := defaultVaultRoot()
	if err != nil {
		return nil, err
	}
	v, err := openVaultStore(root, vaultPassphrase)
	if err != nil {
		return nil, err
	}
	return &Vault{vaultStore: v}, nil
}

// Close is idempotent and wipes the native vault handle.
func (v *Vault) Close() {
	if v != nil && v.vaultStore != nil {
		v.vaultStore.Close()
		v.vaultStore = nil
	}
}

func adoptVaultStore(handle unsafe.Pointer) (*vaultStore, error) {
	if handle == nil {
		return nil, lastError()
	}
	return &vaultStore{handle: handle}, nil
}

// openVaultStore opens vault directory.
func openVaultStore(root string, password []byte) (*vaultStore, error) {
	return adoptVaultStore(C.vault_directory_open(charPointer(root), C.size_t(len(root)), bytePointer(password), C.size_t(len(password))))
}

// openOrCreateVaultStore opens or create vault directory.
func openOrCreateVaultStore(root string, password []byte) (*vaultStore, error) {
	return adoptVaultStore(C.vault_directory_open_or_create(charPointer(root), C.size_t(len(root)), bytePointer(password), C.size_t(len(password))))
}

// replaceVaultStore updates vault directory.
func replaceVaultStore(root string, password []byte) (*vaultStore, error) {
	return adoptVaultStore(C.vault_directory_replace(charPointer(root), C.size_t(len(root)), bytePointer(password), C.size_t(len(password))))
}

// openOrCreateDefaultVaultStore opens or create default vault directory.
func openOrCreateDefaultVaultStore(password []byte) (*vaultStore, error) {
	return adoptVaultStore(C.vault_directory_open_or_create_default(bytePointer(password), C.size_t(len(password))))
}

// replaceDefaultVaultStore updates default vault directory.
func replaceDefaultVaultStore(password []byte) (*vaultStore, error) {
	return adoptVaultStore(C.vault_directory_replace_default(bytePointer(password), C.size_t(len(password))))
}

// changeVaultPassword updates vault directory password.
func changeVaultPassword(root string, oldPassword, newPassword []byte) error {
	return require(bool(C.vault_directory_change_password(charPointer(root), C.size_t(len(root)), bytePointer(oldPassword), C.size_t(len(oldPassword)), bytePointer(newPassword), C.size_t(len(newPassword)))))
}

// ChangeVaultPassword updates a Vault passphrase without opening or replacing
// the Vault.
func ChangeVaultPassword(root string, oldPassword, newPassword []byte) error {
	return changeVaultPassword(root, oldPassword, newPassword)
}

// changeDefaultVaultPassword updates default vault directory password.
func changeDefaultVaultPassword(oldPassword, newPassword []byte) error {
	return require(bool(C.vault_directory_change_default_password(bytePointer(oldPassword), C.size_t(len(oldPassword)), bytePointer(newPassword), C.size_t(len(newPassword)))))
}

// defaultVaultRoot returns or performs default vault directory.
func defaultVaultRoot() (string, error) { return takeString(C.vault_default_directory()) }

// DefaultVaultRoot returns the host path containing the default Vault.
func DefaultVaultRoot() (string, error) { return defaultVaultRoot() }

// DefaultVaultPath returns or performs default vault path.
func DefaultVaultPath() (string, error) { return takeString(C.vault_default_path()) }

// BackupDefaultVault returns or performs backup default vault.
func BackupDefaultVault(path string, overwrite bool) (*VaultBackupManifest, error) {
	return decodeResult(C.vault_backup_default(charPointer(path), C.size_t(len(path)), C.bool(overwrite)), decodeVaultBackupManifest)
}

// RestoreDefaultVault returns or performs restore default vault.
func RestoreDefaultVault(path string, overwrite bool) (*VaultBackupManifest, error) {
	return decodeResult(C.vault_restore_default(charPointer(path), C.size_t(len(path)), C.bool(overwrite)), decodeVaultBackupManifest)
}

// Close releases the native resources held by close.
func (vault *vaultStore) Close() {
	if vault != nil && vault.handle != nil {
		C.vault_directory_free(vault.handle)
		vault.handle = nil
	}
}

// Root returns or performs root.
func (vault *vaultStore) Root() (string, error) {
	return takeString(C.vault_directory_root(vault.handle))
}

// StructureVersion returns or performs structure version.
func (vault *vaultStore) StructureVersion() uint32 {
	return uint32(C.vault_directory_structure_version(vault.handle))
}

// ListPrivateKeys lists private keys.
func (vault *vaultStore) ListPrivateKeys() ([]string, error) {
	return decodeResult(C.vault_directory_list_private_keys(vault.handle), decodeStringList)
}

// ListPrivateKeyNames lists private key names.
func (vault *vaultStore) ListPrivateKeyNames() ([]string, error) {
	return decodeResult(C.vault_directory_list_private_key_names(vault.handle), decodeStringList)
}

// ListContactNames lists contact names.
func (vault *vaultStore) ListContactNames() ([]string, error) {
	return decodeResult(C.vault_directory_list_contact_names(vault.handle), decodeStringList)
}

// ListFormAliases lists form aliases.
func (vault *vaultStore) ListFormAliases() ([]string, error) {
	return decodeResult(C.vault_directory_list_form_aliases(vault.handle), decodeStringList)
}

// PrivateKeyExists returns or performs private key exists.
func (vault *vaultStore) PrivateKeyExists(name string) bool {
	return bool(C.vault_directory_private_key_exists(vault.handle, charPointer(name), C.size_t(len(name))))
}

// DeletePrivateKey removes private key.
func (vault *vaultStore) DeletePrivateKey(name string) error {
	return require(bool(C.vault_directory_delete_private_key(vault.handle, charPointer(name), C.size_t(len(name)))))
}

// StorePrivateKey stores private key.
func (vault *vaultStore) StorePrivateKey(name string, key *ContactKeyPair) error {
	return require(bool(C.vault_directory_store_private_key(vault.handle, charPointer(name), C.size_t(len(name)), key.handle)))
}

// LoadPrivateKey loads private key.
func (vault *vaultStore) LoadPrivateKey(name string) (*ContactKeyPair, error) {
	h := C.vault_directory_load_private_key(vault.handle, charPointer(name), C.size_t(len(name)))
	if h == nil {
		return nil, lastError()
	}
	return &ContactKeyPair{handle: h}, nil
}

// LoadPrivateKeyGeneration loads private key generation.
func (vault *vaultStore) LoadPrivateKeyGeneration(name string, index uint16) (*ContactKeyPair, error) {
	h := C.vault_directory_load_private_key_generation(vault.handle, charPointer(name), C.size_t(len(name)), C.uint16_t(index))
	if h == nil {
		return nil, lastError()
	}
	return &ContactKeyPair{handle: h}, nil
}

// StoreContact stores contact.
func (vault *vaultStore) StoreContact(name string, key *ContactPublicKey) error {
	return require(bool(C.vault_directory_store_contact(vault.handle, charPointer(name), C.size_t(len(name)), key.handle)))
}

// LoadContact loads contact.
func (vault *vaultStore) LoadContact(name string) (*ContactPublicKey, error) {
	h := C.vault_directory_load_contact(vault.handle, charPointer(name), C.size_t(len(name)))
	if h == nil {
		return nil, lastError()
	}
	return &ContactPublicKey{handle: h}, nil
}

// ContactExists returns or performs contact exists.
func (vault *vaultStore) ContactExists(name string) bool {
	return bool(C.vault_directory_contact_exists(vault.handle, charPointer(name), C.size_t(len(name))))
}

// DeleteContact removes contact.
func (vault *vaultStore) DeleteContact(name string) error {
	return require(bool(C.vault_directory_delete_contact(vault.handle, charPointer(name), C.size_t(len(name)))))
}

// ListContacts lists contacts.
func (vault *vaultStore) ListContacts() ([]Contact, error) {
	return decodeResult(C.vault_directory_list_contacts(vault.handle), decodeContactList)
}

// StoreProfileEmail stores profile email.
func (vault *vaultStore) StoreProfileEmail(name, email string) error {
	return require(bool(C.vault_directory_store_profile_email(vault.handle, charPointer(name), C.size_t(len(name)), charPointer(email), C.size_t(len(email)))))
}

// ItemDescription gets/sets/clears encrypted guidance; commit Lockbox writes.
// Field guidance belongs to the definition. Pass nil for unused field/text.
func (box *vaultStore) ItemDescription(target, reference, operation string, field, text *string) (*string, error) {
	data, err := json.Marshal(map[string]any{"target": target, "reference": reference, "operation": operation, "field": field, "text": text})
	if err != nil {
		return nil, err
	}
	request := string(data)
	return decodeResult(C.vault_directory_item_description(box.handle, charPointer(request), C.size_t(len(request))), decodeOptionalString)
}

// ProfileEmail returns or performs profile email.
func (vault *vaultStore) ProfileEmail(name string) (*string, error) {
	return decodeResult(C.vault_directory_profile_email(vault.handle, charPointer(name), C.size_t(len(name))), decodeOptionalString)
}

// StoreBackup stores backup.
func (vault *vaultStore) StoreBackup(id, value []byte) error {
	return require(bool(C.vault_directory_store_backup(vault.handle, bytePointer(id), C.size_t(len(id)), bytePointer(value), C.size_t(len(value)))))
}

// LoadBackup loads backup.
func (vault *vaultStore) LoadBackup(id []byte) ([]byte, error) {
	return takeBuffer(C.vault_directory_load_backup(vault.handle, bytePointer(id), C.size_t(len(id))))
}

// BackupCount returns or performs backup count.
func (vault *vaultStore) BackupCount() uint64 {
	return uint64(C.vault_directory_backup_count(vault.handle))
}

// RestorePrivateKey returns or performs restore private key.
func (vault *vaultStore) RestorePrivateKey(name string, key *ContactKeyPair, signing *ProfileSigningKeyPair, overwrite bool) error {
	return require(bool(C.vault_directory_restore_private_key(vault.handle, charPointer(name), C.size_t(len(name)), key.handle, signing.handle, C.bool(overwrite))))
}

// LoadProfileSigningKey loads the current signing identity for a Vault Profile.
func (vault *vaultStore) LoadProfileSigningKey(name string) (*ProfileSigningKeyPair, error) {
	h := C.vault_directory_load_owner_signing_key(vault.handle, charPointer(name), C.size_t(len(name)))
	if h == nil {
		return nil, lastError()
	}
	return &ProfileSigningKeyPair{handle: h}, nil
}

// LoadProfileSigningKeyGeneration loads one historical signing identity for a Vault Profile.
func (vault *vaultStore) LoadProfileSigningKeyGeneration(name string, index uint16) (*ProfileSigningKeyPair, error) {
	h := C.vault_directory_load_owner_signing_key_generation(vault.handle, charPointer(name), C.size_t(len(name)), C.uint16_t(index))
	if h == nil {
		return nil, lastError()
	}
	return &ProfileSigningKeyPair{handle: h}, nil
}

// StoreContactSigningKey stores contact signing key.
func (vault *vaultStore) StoreContactSigningKey(name string, key *ProfileSigningPublicKey) error {
	return require(bool(C.vault_directory_store_contact_signing_key(vault.handle, charPointer(name), C.size_t(len(name)), key.handle)))
}

// LoadContactSigningKey loads contact signing key.
func (vault *vaultStore) LoadContactSigningKey(name string) (*ProfileSigningPublicKey, error) {
	h := C.vault_directory_load_contact_signing_key(vault.handle, charPointer(name), C.size_t(len(name)))
	if h == nil {
		return nil, lastError()
	}
	return &ProfileSigningPublicKey{handle: h}, nil
}

// ListProfileGenerations lists profile generations.
func (vault *vaultStore) ListProfileGenerations(name string) (*ProfileHistory, error) {
	return decodeResult(C.vault_directory_list_profile_generations(vault.handle, charPointer(name), C.size_t(len(name))), decodeProfileHistory)
}

// RotatePrivateKey updates private key.
func (vault *vaultStore) RotatePrivateKey(name string) (*ProfileHistory, error) {
	return decodeResult(C.vault_directory_rotate_private_key(vault.handle, charPointer(name), C.size_t(len(name))), decodeProfileHistory)
}

// RememberLockbox stores lockbox.
func (vault *vaultStore) RememberLockbox(id []byte, path string) error {
	return require(bool(C.vault_directory_remember_lockbox(vault.handle, bytePointer(id), C.size_t(len(id)), charPointer(path), C.size_t(len(path)))))
}

// ListKnownLockboxes lists known lockboxes.
// SetLockboxAlias Sets or replaces a normalized alias for a remembered identity.
func (vault *vaultStore) SetLockboxAlias(name string, id []byte) error {
	return require(bool(C.vault_directory_set_lockbox_alias(vault.handle, charPointer(name), C.size_t(len(name)), bytePointer(id), C.size_t(len(id)))))
}

// ListLockboxAliases Lists aliases without opening their targets.
func (vault *vaultStore) ListLockboxAliases() ([]LockboxAlias, error) {
	return decodeResult(C.vault_directory_list_lockbox_aliases(vault.handle), decodeLockboxAliasList)
}

// RemoveLockboxAlias Removes only the alias, preserving the target.
func (vault *vaultStore) RemoveLockboxAlias(name string) error {
	return require(bool(C.vault_directory_remove_lockbox_alias(vault.handle, charPointer(name), C.size_t(len(name)))))
}

// ResolveLockboxAlias Resolves metadata; verify target identity before opening its path.
func (vault *vaultStore) ResolveLockboxAlias(name string) (*KnownLockbox, error) {
	return decodeResult(C.vault_directory_resolve_lockbox_alias(vault.handle, charPointer(name), C.size_t(len(name))), decodeKnownLockbox)
}

// ListKnownLockboxes lists remembered identities and paths.
func (vault *vaultStore) ListKnownLockboxes() ([]KnownLockbox, error) {
	return decodeResult(C.vault_directory_list_known_lockboxes(vault.handle), decodeKnownLockboxList)
}

// ForgetLockbox removes lockbox.
func (vault *vaultStore) ForgetLockbox(path string) error {
	return require(bool(C.vault_directory_forget_lockbox(vault.handle, charPointer(path), C.size_t(len(path)))))
}

// RememberAccessSlotLabel stores access slot label.
func (vault *vaultStore) RememberAccessSlotLabel(id []byte, slotID uint64, name string) error {
	return require(bool(C.vault_directory_remember_access_slot_label(vault.handle, bytePointer(id), C.size_t(len(id)), C.uint64_t(slotID), charPointer(name), C.size_t(len(name)))))
}

// ListAccessSlotLabels lists access slot labels.
func (vault *vaultStore) ListAccessSlotLabels(id []byte) ([]AccessSlotLabel, error) {
	return decodeResult(C.vault_directory_list_access_slot_labels(vault.handle, bytePointer(id), C.size_t(len(id))), decodeAccessSlotLabelList)
}

// FindAccessSlotLabels returns or performs find access slot labels.
func (vault *vaultStore) FindAccessSlotLabels(id []byte, name string) ([]AccessSlotLabel, error) {
	return decodeResult(C.vault_directory_find_access_slot_labels(vault.handle, bytePointer(id), C.size_t(len(id)), charPointer(name), C.size_t(len(name))), decodeAccessSlotLabelList)
}

// ForgetAccessSlotLabel removes access slot label.
func (vault *vaultStore) ForgetAccessSlotLabel(id []byte, slotID uint64) error {
	return require(bool(C.vault_directory_forget_access_slot_label(vault.handle, bytePointer(id), C.size_t(len(id)), C.uint64_t(slotID))))
}

// DefineForm returns or performs define form.
func (vault *vaultStore) DefineForm(alias, name, description string, fields []FormField) (*FormDefinition, error) {
	encoded := encodeFormFields(fields)
	return decodeResult(C.vault_directory_define_form(vault.handle, charPointer(alias), C.size_t(len(alias)), charPointer(name), C.size_t(len(name)), charPointer(description), C.size_t(len(description)), bytePointer(encoded), C.size_t(len(encoded))), decodeFormDefinition)
}

// ResolveForm returns or performs resolve form.
func (vault *vaultStore) ResolveForm(reference string) (*FormDefinition, error) {
	return decodeResult(C.vault_directory_resolve_form(vault.handle, charPointer(reference), C.size_t(len(reference))), decodeFormDefinition)
}

// ListForms lists forms.
func (vault *vaultStore) ListForms() ([]FormDefinition, error) {
	return decodeResult(C.vault_directory_list_forms(vault.handle), decodeFormDefinitionList)
}

// ListFormRevisions lists form revisions.
func (vault *vaultStore) ListFormRevisions(typeID string) ([]FormDefinition, error) {
	return decodeResult(C.vault_directory_list_form_revisions(vault.handle, charPointer(typeID), C.size_t(len(typeID))), decodeFormDefinitionList)
}

// ReadOnlyVault reads stored credentials and metadata without modifying records.
// A caller with the Vault passphrase can retrieve private keys and passwords.
type ReadOnlyVault struct{ handle unsafe.Pointer }

// openReadOnlyVault opens read only vault directory.
func openReadOnlyVault(root string, password []byte) (*ReadOnlyVault, error) {
	h := C.vault_read_only_open(charPointer(root), C.size_t(len(root)), bytePointer(password), C.size_t(len(password)))
	if h == nil {
		return nil, lastError()
	}
	return &ReadOnlyVault{handle: h}, nil
}

// OpenReadOnlyVault opens an existing Vault for concurrent credential and metadata reads.
func OpenReadOnlyVault(root string, vaultPassphrase []byte) (*ReadOnlyVault, error) {
	return openReadOnlyVault(root, vaultPassphrase)
}

// openDefaultReadOnlyVault opens default read only vault directory.
func openDefaultReadOnlyVault(password []byte) (*ReadOnlyVault, error) {
	h := C.vault_read_only_open_default(bytePointer(password), C.size_t(len(password)))
	if h == nil {
		return nil, lastError()
	}
	return &ReadOnlyVault{handle: h}, nil
}

// OpenDefaultReadOnlyVault opens the default Vault for concurrent credential and metadata reads.
func OpenDefaultReadOnlyVault(vaultPassphrase []byte) (*ReadOnlyVault, error) {
	return openDefaultReadOnlyVault(vaultPassphrase)
}

// LoadPrivateKey returns an existing profile private key; close the returned key after use.
func (vault *ReadOnlyVault) LoadPrivateKey(name string) (*ContactKeyPair, error) {
	h := C.vault_read_only_load_private_key(vault.handle, charPointer(name), C.size_t(len(name)))
	if h == nil {
		return nil, lastError()
	}
	return &ContactKeyPair{handle: h}, nil
}

// LoadPrivateKeyGeneration returns one stored historical private key.
func (vault *ReadOnlyVault) LoadPrivateKeyGeneration(name string, index uint16) (*ContactKeyPair, error) {
	h := C.vault_read_only_load_private_key_generation(vault.handle, charPointer(name), C.size_t(len(name)), C.uint16_t(index))
	if h == nil {
		return nil, lastError()
	}
	return &ContactKeyPair{handle: h}, nil
}

// LoadProfileSigningKey returns an existing signing key or a NotFound error; it never generates one.
func (vault *ReadOnlyVault) LoadProfileSigningKey(name string) (*ProfileSigningKeyPair, error) {
	h := C.vault_read_only_load_owner_signing_key(vault.handle, charPointer(name), C.size_t(len(name)))
	if h == nil {
		return nil, lastError()
	}
	return &ProfileSigningKeyPair{handle: h}, nil
}

// LoadProfileSigningKeyGeneration returns a stored historical signing key.
func (vault *ReadOnlyVault) LoadProfileSigningKeyGeneration(name string, index uint16) (*ProfileSigningKeyPair, error) {
	h := C.vault_read_only_load_owner_signing_key_generation(vault.handle, charPointer(name), C.size_t(len(name)), C.uint16_t(index))
	if h == nil {
		return nil, lastError()
	}
	return &ProfileSigningKeyPair{handle: h}, nil
}

// WithProfilePassword gives callback temporary plaintext bytes from a stored password profile.
func (vault *ReadOnlyVault) WithProfilePassword(name string, callback func([]byte) error) error {
	h := C.vault_read_only_load_profile_password(vault.handle, charPointer(name), C.size_t(len(name)))
	if h == nil {
		return lastError()
	}
	return withSecret(func(output *unsafe.Pointer) bool { *output = h; return true }, callback)
}

// WithRememberedPassword gives callback a remembered password if it exists and clears the transfer bytes.
func (vault *ReadOnlyVault) WithRememberedPassword(id []byte, callback func([]byte) error) (bool, error) {
	present := false
	err := withSecret(func(output *unsafe.Pointer) bool {
		return bool(C.vault_read_only_remembered_password(vault.handle, bytePointer(id), C.size_t(len(id)), output))
	}, func(secret []byte) error {
		present = true
		return callback(secret)
	})
	return present, err
}

// ListProfileNames lists profile names.
func (vault *ReadOnlyVault) ListProfileNames() ([]string, error) {
	return decodeResult(C.vault_read_only_list_profile_names(vault.handle), decodeStringList)
}

// ListContactNames lists contact names.
func (vault *ReadOnlyVault) ListContactNames() ([]string, error) {
	return decodeResult(C.vault_read_only_list_contact_names(vault.handle), decodeStringList)
}

// ListFormAliases lists form aliases.
func (vault *ReadOnlyVault) ListFormAliases() ([]string, error) {
	return decodeResult(C.vault_read_only_list_form_aliases(vault.handle), decodeStringList)
}

// ListKnownLockboxes lists known lockboxes.
// ListLockboxAliases Lists aliases without opening their targets.
func (vault *ReadOnlyVault) ListLockboxAliases() ([]LockboxAlias, error) {
	return decodeResult(C.vault_read_only_list_lockbox_aliases(vault.handle), decodeLockboxAliasList)
}

// ResolveLockboxAlias Resolves metadata; verify target identity before opening its path.
func (vault *ReadOnlyVault) ResolveLockboxAlias(name string) (*KnownLockbox, error) {
	return decodeResult(C.vault_read_only_resolve_lockbox_alias(vault.handle, charPointer(name), C.size_t(len(name))), decodeKnownLockbox)
}

// ListKnownLockboxes lists remembered identities and paths.
func (vault *ReadOnlyVault) ListKnownLockboxes() ([]KnownLockbox, error) {
	return decodeResult(C.vault_read_only_list_known_lockboxes(vault.handle), decodeKnownLockboxList)
}

// Close releases the native resources held by close.
func (vault *ReadOnlyVault) Close() {
	if vault != nil && vault.handle != nil {
		C.vault_read_only_free(vault.handle)
		vault.handle = nil
	}
}

// SeedForms returns or performs seed forms.
func (vault *vaultStore) SeedForms() uint {
	return uint(C.vault_directory_seed_forms(vault.handle))
}

// RememberPassword stores password.
func (vault *vaultStore) RememberPassword(id, password []byte) error {
	return require(bool(C.vault_directory_remember_password(vault.handle, bytePointer(id), C.size_t(len(id)), bytePointer(password), C.size_t(len(password)))))
}

// RememberedPassword returns or performs remembered password.
func (vault *vaultStore) RememberedPassword(id []byte) ([]byte, error) {
	return takeBuffer(C.vault_directory_remembered_password(vault.handle, bytePointer(id), C.size_t(len(id))))
}

// AgentIsRunning returns or performs agent is running.
func AgentIsRunning() bool { return bool(C.vault_is_running()) }

// ServeAgent returns or performs serve agent.
func ServeAgent() error { return require(bool(C.vault_agent_serve())) }

// VerifyAgentTransport verifies agent transport.
func VerifyAgentTransport() error { return require(bool(C.vault_agent_verify_transport())) }

// ForgetAllAgentSecrets removes all agent secrets.
func ForgetAllAgentSecrets() error { return require(bool(C.vault_forget_all())) }

// StopAgent stops agent.
func StopAgent() error { return require(bool(C.vault_agent_stop())) }

// StartAgent starts agent.
func StartAgent() error { return require(bool(C.vault_agent_start())) }

// PutAgentKey stores agent key.
func PutAgentKey(id, key []byte) error {
	return require(bool(C.vault_agent_put(bytePointer(id), C.size_t(len(id)), bytePointer(key), C.size_t(len(key)))))
}

// GetAgentKey returns agent key.
func GetAgentKey(id []byte) ([]byte, error) {
	return takeBuffer(C.vault_agent_get(bytePointer(id), C.size_t(len(id))))
}

// ForgetAgentKey removes agent key.
func ForgetAgentKey(id []byte) error {
	return require(bool(C.vault_agent_forget(bytePointer(id), C.size_t(len(id)))))
}

// ListAgentKeys lists agent keys.
func ListAgentKeys() ([]AgentEntry, error) {
	return decodeResult(C.vault_agent_list(), decodeAgentEntryList)
}

// AgentSleepSupport returns or performs agent sleep support.
func AgentSleepSupport() (*SleepSupport, error) {
	return decodeResult(C.vault_agent_sleep_support(), decodeSleepSupport)
}

// AgentLogPath returns or performs agent log path.
func AgentLogPath() (string, error) { return takeString(C.vault_agent_log_path()) }

// AgentLogDestination returns or performs agent log destination.
func AgentLogDestination() (string, error) { return takeString(C.vault_agent_log_destination()) }

// PutAgentVaultUnlockKey stores agent vault unlock key.
func PutAgentVaultUnlockKey(vaultID string, key []byte, ttlSeconds uint64) error {
	return require(bool(C.vault_agent_put_vault_unlock_key(charPointer(vaultID), C.size_t(len(vaultID)), bytePointer(key), C.size_t(len(key)), C.uint64_t(ttlSeconds))))
}

// GetAgentVaultUnlockKey returns agent vault unlock key.
func GetAgentVaultUnlockKey(vaultID string) ([]byte, error) {
	return takeBuffer(C.vault_agent_get_vault_unlock_key(charPointer(vaultID), C.size_t(len(vaultID))))
}

// ForgetAgentVaultUnlockKey removes agent vault unlock key.
func ForgetAgentVaultUnlockKey(vaultID string) error {
	return require(bool(C.vault_agent_forget_vault_unlock_key(charPointer(vaultID), C.size_t(len(vaultID)))))
}

// CacheAgentProfileSigningKey caches a signing identity for a Vault Profile.
func CacheAgentProfileSigningKey(vaultID, profile string, key *ProfileSigningKeyPair, ttlSeconds uint64) error {
	return require(bool(C.vault_agent_put_owner_signing_key(charPointer(vaultID), C.size_t(len(vaultID)), charPointer(profile), C.size_t(len(profile)), key.handle, C.uint64_t(ttlSeconds))))
}

// AgentProfileSigningKey returns the cached signing identity for a Vault Profile.
func AgentProfileSigningKey(vaultID, profile string) (*ProfileSigningKeyPair, error) {
	h := C.vault_agent_get_owner_signing_key(charPointer(vaultID), C.size_t(len(vaultID)), charPointer(profile), C.size_t(len(profile)))
	if h == nil {
		return nil, lastError()
	}
	return &ProfileSigningKeyPair{handle: h}, nil
}

// ForgetAgentProfileSigningKey removes a cached Vault Profile signing identity.
func ForgetAgentProfileSigningKey(vaultID, profile string) error {
	return require(bool(C.vault_agent_forget_owner_signing_key(charPointer(vaultID), C.size_t(len(vaultID)), charPointer(profile), C.size_t(len(profile)))))
}

// AgentActivity is a token kept alive while an operation needs secrets cached
// by the Session Agent. Close it afterward so unused secrets can expire.
type AgentActivity struct{ handle unsafe.Pointer }

// BeginAgentActivity starts agent activity.
func BeginAgentActivity(kind string) (*AgentActivity, error) {
	h := C.vault_agent_begin_activity(charPointer(kind), C.size_t(len(kind)))
	if h == nil {
		return nil, lastError()
	}
	return &AgentActivity{handle: h}, nil
}

// AgentSession explicitly controls the single optional Session Agent process.
// It caches temporary lockbox content keys; it does not keep archive file
// handles open and it is not an authentication boundary while a persistent
// vault credential can be retrieved without user interaction.
type AgentSession struct{}

// SessionAgent returns the process-local agent controller.
func SessionAgent() *AgentSession { return &AgentSession{} }

// Start starts the optional Session Agent.
func (a *AgentSession) Start() error { return StartAgent() }

// Close stops the optional Session Agent and forgets its temporary entries.
func (a *AgentSession) Close() error { return StopAgent() }

// IsRunning reports whether the Session Agent is running.
func (a *AgentSession) IsRunning() bool { return AgentIsRunning() }

// CloseLockbox forgets the agent's temporary content-key entry for lockboxID.
func (a *AgentSession) CloseLockbox(lockboxID []byte) error { return ForgetAgentKey(lockboxID) }

// CloseAll forgets every temporary content-key entry held by the agent.
func (a *AgentSession) CloseAll() error { return ForgetAllAgentSecrets() }

// Begin starts a typed temporary agent activity.
func (a *AgentSession) Begin(kind AgentActivityKind) (*AgentActivity, error) {
	return BeginAgentActivity(string(kind))
}

// Close releases the native resources held by close.
func (activity *AgentActivity) Close() {
	if activity != nil && activity.handle != nil {
		C.vault_agent_end_activity(activity.handle)
		activity.handle = nil
	}
}

// PlatformStatus returns or performs platform status.
func PlatformStatus() (*PlatformCredentialStatus, error) {
	return decodeResult(C.vault_platform_status(), decodePlatformStatus)
}

// SetPlatformScope sets platform scope.
func SetPlatformScope(scope string) error {
	return require(bool(C.vault_platform_set_scope(charPointer(scope), C.size_t(len(scope)))))
}

// EnablePlatformStore returns or performs enable platform store.
func EnablePlatformStore() error { return require(bool(C.vault_platform_enable())) }

// DisablePlatformStore returns or performs disable platform store.
func DisablePlatformStore() error { return require(bool(C.vault_platform_disable())) }

// PlatformStoreDisabled returns or performs platform store disabled.
func PlatformStoreDisabled() bool { return bool(C.vault_platform_disabled()) }

// PutPlatformPassword stores platform password.
func PutPlatformPassword(password []byte) error {
	return require(bool(C.vault_platform_put_password(bytePointer(password), C.size_t(len(password)))))
}

// GetPlatformPassword returns platform password.
func GetPlatformPassword() ([]byte, error) { return takeBuffer(C.vault_platform_get_password()) }

// ForgetPlatformPassword removes platform password.
func ForgetPlatformPassword() error { return require(bool(C.vault_platform_forget_password())) }

// LockboxSession is a session for opening lockboxes by host path, caching
// short-lived passwords, and committing and closing locally used files.
type LockboxSession struct{ handle unsafe.Pointer }

// openLockboxSession opens local vault.
func openLockboxSession() (*LockboxSession, error) {
	h := C.vault_local()
	if h == nil {
		return nil, lastError()
	}
	return &LockboxSession{handle: h}, nil
}

// OpenLockboxSession opens the path-based lockbox workflow. The Session Agent
// remains independent and is never contacted implicitly.
func OpenLockboxSession() (*LockboxSession, error) { return openLockboxSession() }

// Close releases the native resources held by close.
func (vault *LockboxSession) Close() {
	if vault != nil && vault.handle != nil {
		C.vault_free(vault.handle)
		vault.handle = nil
	}
}

// CreateWithPassword creates with password.
func (vault *LockboxSession) CreateWithPassword(path string, password []byte) (*Lockbox, error) {
	return adoptLockbox(C.vault_create_lockbox_password(vault.handle, charPointer(path), C.size_t(len(path)), bytePointer(password), C.size_t(len(password))))
}

// OpenWithPassword opens with password.
func (vault *LockboxSession) OpenWithPassword(path string, password []byte) (*Lockbox, error) {
	return adoptLockbox(C.vault_open_lockbox_password(vault.handle, charPointer(path), C.size_t(len(path)), bytePointer(password), C.size_t(len(password))))
}

// CreateWithContentKey creates with content key.
func (vault *LockboxSession) CreateWithContentKey(path string, key []byte, signing *ProfileSigningKeyPair) (*Lockbox, error) {
	return adoptLockbox(C.vault_create_lockbox_content_key(vault.handle, charPointer(path), C.size_t(len(path)), bytePointer(key), C.size_t(len(key)), signing.handle))
}

// OpenWithContentKey opens with content key.
func (vault *LockboxSession) OpenWithContentKey(path string, key []byte, signing *ProfileSigningKeyPair) (*Lockbox, error) {
	return adoptLockbox(C.vault_open_lockbox_content_key(vault.handle, charPointer(path), C.size_t(len(path)), bytePointer(key), C.size_t(len(key)), signing.handle))
}

// CreateForContact creates for contact.
func (vault *LockboxSession) CreateForContact(path string, contact *ContactPublicKey, name string, signing *ProfileSigningKeyPair) (*Lockbox, error) {
	return adoptLockbox(C.vault_create_lockbox_contact(vault.handle, charPointer(path), C.size_t(len(path)), contact.handle, charPointer(name), C.size_t(len(name)), signing.handle))
}

// CachePassword stores password.
func (vault *LockboxSession) CachePassword(path string, password []byte, ttlSeconds uint64) error {
	return require(bool(C.vault_cache_lockbox_password(vault.handle, charPointer(path), C.size_t(len(path)), bytePointer(password), C.size_t(len(password)), C.uint64_t(ttlSeconds))))
}

// CloseLockbox releases the native resources held by lockbox.
func (vault *LockboxSession) CloseLockbox(path string) error {
	return require(bool(C.vault_close_lockbox(vault.handle, charPointer(path), C.size_t(len(path)))))
}

// CloseAll releases the native resources held by all.
func (vault *LockboxSession) CloseAll() error { return require(bool(C.vault_close_all(vault.handle))) }

// ContactExchange retains protected native credentials without retaining a Vault lock.
// Close the session promptly; the Session Agent is never used.
type ComparisonChannel string

const (
	// InPerson compares with the person present.
	InPerson ComparisonChannel = "in-person"
	// KnownPhoneCall calls an independently known number.
	KnownPhoneCall ComparisonChannel = "known-phone-call"
	// TrustedMessenger uses an independently authenticated messenger.
	TrustedMessenger ComparisonChannel = "trusted-messenger"
)

// ContactExchange retains protected credentials but no Vault lock.
type ContactExchange struct{ handle unsafe.Pointer }

// OpenContactExchange opens a session for an existing Vault file.
func OpenContactExchange(path string, vaultPassphrase []byte) (*ContactExchange, error) {
	handle := C.contact_exchange_open(charPointer(path), C.size_t(len(path)), bytePointer(vaultPassphrase), C.size_t(len(vaultPassphrase)))
	if handle == nil {
		return nil, &NativeError{Message: C.GoString(C.buffer_last_error())}
	}
	return &ContactExchange{handle: handle}, nil
}
func (session *ContactExchange) execute(request map[string]any) ([]ContactExchangeStatus, error) {
	if session.handle == nil {
		return nil, fmt.Errorf("exchange session is closed")
	}
	bytes, err := json.Marshal(request)
	if err != nil {
		return nil, err
	}
	text := string(bytes)
	return decodeResult(C.contact_exchange_execute(session.handle, charPointer(text), C.size_t(len(text))), decodeContactExchangeStatusList)
}
func exchangeOne(values []ContactExchangeStatus, err error) (ContactExchangeStatus, error) {
	if err != nil {
		return ContactExchangeStatus{}, err
	}
	if len(values) != 1 {
		return ContactExchangeStatus{}, fmt.Errorf("invalid exchange response")
	}
	return values[0], nil
}

// Invite creates an invitation sharing both public keys; retry pending delivery with List.
// Example:
// ```
// session, err := revault.OpenContactExchange(vaultPath, vaultPassphrase)
// if err != nil { return err }
// defer session.Close()
//
//	offer, err := session.Invite(relayOrigin, "default", "bob@example.com", 24)
//	if err != nil { return err }
//	if offer.RelayPending { _, err = session.List(false) }
//	if err != nil { return err }
//
// ```
func (session *ContactExchange) Invite(relay, profile, recipientEmail string, ttlHours uint32) (ContactExchangeStatus, error) {
	return exchangeOne(session.execute(map[string]any{"operation": "invite", "relay": relay, "profile": profile, "recipient_email": recipientEmail, "ttl_hours": ttlHours}))
}

// Accept returns the selected profile's complete public identity.
// Example:
// ```
// session, err := revault.OpenContactExchange(vaultPath, vaultPassphrase)
// if err != nil { return err }
// defer session.Close()
//
//	reply, err := session.Accept(invitationURL, "default")
//	if err != nil { return err }
//	fmt.Println(reply.Fingerprint)
//
// ```
func (session *ContactExchange) Accept(invitation, profile string) (ContactExchangeStatus, error) {
	return exchangeOne(session.execute(map[string]any{"operation": "accept", "invitation": invitation, "profile": profile}))
}

// List returns public status, optionally avoiding relay requests.
// Example:
// ```
// session, err := revault.OpenContactExchange(vaultPath, vaultPassphrase)
// if err != nil { return err }
// defer session.Close()
//
//	statuses, err := session.List(true)
//	if err != nil { return err }
//	for _, status := range statuses { fmt.Println(status.Id) }
//
// ```
func (session *ContactExchange) List(offline bool) ([]ContactExchangeStatus, error) {
	return session.execute(map[string]any{"operation": "list", "offline": offline})
}

// Verify saves both keys after independent full-fingerprint comparison through in-person, known-phone-call or trusted-messenger.
// Example:
// ```
// session, err := revault.OpenContactExchange(vaultPath, vaultPassphrase)
// if err != nil { return err }
// defer session.Close()
//
//	// After independent identity and full-fingerprint comparison:
//	_, err = session.Verify(exchangeID, "bob", comparedFingerprint, revault.InPerson)
//	if err != nil { return err }
//
// ```
func (session *ContactExchange) Verify(id, contactName, fingerprint string, channel ComparisonChannel) (ContactExchangeStatus, error) {
	return exchangeOne(session.execute(map[string]any{"operation": "verify", "id": id, "contact_name": contactName, "fingerprint": fingerprint, "channel": channel}))
}

// VerifyAuthor authenticates an archive against the saved contact signing key.
// Example:
// ```
// session, err := revault.OpenContactExchange(vaultPath, vaultPassphrase)
// if err != nil { return err }
// defer session.Close()
//
//	if err := session.VerifyAuthor("alice", receivedArchivePath); err != nil { return err }
//
// ```
func (session *ContactExchange) VerifyAuthor(contactName, lockboxPath string) error {
	_, err := session.execute(map[string]any{"operation": "verify_author", "contact_name": contactName, "lockbox_path": lockboxPath})
	return err
}

// Cancel cancels an owned invitation before acceptance.
// Example:
// ```
// session, err := revault.OpenContactExchange(vaultPath, vaultPassphrase)
// if err != nil { return err }
// defer session.Close()
//
//	if err := session.Cancel(exchangeID); err != nil { return err }
//
// ```
func (session *ContactExchange) Cancel(id string) error {
	_, err := session.execute(map[string]any{"operation": "cancel", "id": id})
	return err
}

// Forget removes local exchange state while preserving contacts.
// Example:
// ```
// session, err := revault.OpenContactExchange(vaultPath, vaultPassphrase)
// if err != nil { return err }
// defer session.Close()
//
//	if err := session.Forget(exchangeID); err != nil { return err }
//
// ```
func (session *ContactExchange) Forget(id string) error {
	_, err := session.execute(map[string]any{"operation": "forget", "id": id})
	return err
}

// Close releases credentials without cancelling any exchange.
// Example:
// ```
// session, err := revault.OpenContactExchange(vaultPath, vaultPassphrase)
// if err != nil { return err }
// defer session.Close()
//
//	statuses, err := session.List(true)
//	if err != nil { return err }
//	fmt.Println(len(statuses))
//
// ```
func (session *ContactExchange) Close() {
	if session.handle != nil {
		C.contact_exchange_free(session.handle)
		session.handle = nil
	}
}
