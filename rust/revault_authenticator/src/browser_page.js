// Bundled, offline WebAuthn UI. The initial page is deliberately generic:
// no Profile, credential metadata, salt, challenge or request authority is
// delivered before the native one-time pairing code is verified.
"use strict";
const status = document.getElementById("status");
const approve = document.getElementById("approve");
const cancel = document.getElementById("cancel");
const pair = document.getElementById("pair");
const pairInput = document.getElementById("pair-code");
const description = document.getElementById("description");
let CONFIG = null;
let token = "";
let finished = false;
let finalSubmitted = false;
const controller = new AbortController();

pair.addEventListener("click", async () => {
    if (finished || CONFIG) return;
    pair.disabled = true;
    const code = pairInput.value.trim().toUpperCase();
    pairInput.value = "";
    try {
        if (!isSecureContext || !/^session-[a-f0-9]{32}\.revault\.localhost$/.test(location.hostname) ||
            code.length !== 16) throw new Error("pairing-refused");
        const response = await fetch("/pair", {
            method: "POST", mode: "same-origin", credentials: "omit",
            cache: "no-store", redirect: "error",
            headers: {"Content-Type": "application/json"},
            body: JSON.stringify({code})
        });
        if (!response.ok) throw new Error("pairing-refused");
        const config = await response.json();
        if (config.origin !== location.origin || config.rp !== "revault.localhost")
            throw new Error("pairing-refused");
        CONFIG = config;
        token = CONFIG.token;
        CONFIG.token = "";
        if (controller.signal.aborted || finished) {
            // Pairing response could race a pre-pairing cancel. Use the
            // newly received token only to cancel, never to approve.
            finished = false;
            await closeRequest();
            return;
        }
        description.textContent = CONFIG.profile + " — " + CONFIG.operation
            + (CONFIG.target ? " — " + CONFIG.target : "");
        document.getElementById("ancestry").textContent = CONFIG.ancestry;
        document.getElementById("pairing").hidden = true;
        document.getElementById("approval").hidden = false;
        approve.disabled = false;
        status.textContent = "Paired. Check the requested operation, then choose Approve. If a native pairing dialog remains open, approve it too.";
    } catch (_) {
        if (!finished) {
            pair.disabled = false;
            status.textContent = "Pairing code rejected, unavailable or expired. Check the code in your initiating reVault terminal or dialog.";
        }
    }
});
pairInput.addEventListener("keydown", event => {
    if (event.key === "Enter" && !pair.disabled) { event.preventDefault(); pair.click(); }
});

function from64(value) {
    const binary = atob(value.replace(/-/g, "+").replace(/_/g, "/"));
    return Uint8Array.from(binary, c => c.charCodeAt(0));
}
function to64(bytes) {
    const array = new Uint8Array(bytes);
    // Limit the argument count even for larger attestation objects.
    let binary = "";
    for (let i = 0; i < array.length; i += 1024) {
        binary += String.fromCharCode(...array.subarray(i, i + 1024));
    }
    return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}
function descriptor(id) {
    return {type: "public-key", id: from64(id)};
}
async function post(payload) {
    if (finished) throw new Error("closed");
    const current = token;
    token = "";
    const response = await fetch("/result", {
        method: "POST",
        mode: "same-origin",
        credentials: "omit",
        cache: "no-store",
        redirect: "error",
        headers: {"Content-Type": "application/json", "X-ReVault-Token": current},
        body: JSON.stringify(payload)
    });
    if (!response.ok) throw new Error("rejected");
    return response.json();
}
async function closeRequest() {
    // Final authenticated submission is the point of no browser-side
    // cancellation. A late queued click must not promise cancellation.
    if (finalSubmitted) return;
    if (!finished && token) {
        try { await post({kind: "cancel"}); } catch (_) {}
    }
    finished = true;
    token = "";
    status.textContent = "Cancelled. No credential was accepted.";
}
cancel.addEventListener("click", () => {
    if (finalSubmitted || finished) return;
    controller.abort();
    pairInput.value = "";
    pair.disabled = true;
    approve.disabled = true;
    cancel.disabled = true;
    void closeRequest();
});
approve.addEventListener("click", async () => {
    if (!CONFIG || finished) return;
    approve.disabled = true;
    try {
        if (!isSecureContext || location.origin !== CONFIG.origin ||
            !navigator.credentials || !window.PublicKeyCredential) {
            throw new Error("unsupported");
        }
        let ids = CONFIG.ids;
        let challenge = CONFIG.challenge;
        const salt = from64(CONFIG.salt);
        if (CONFIG.enrol) {
            status.textContent = "Choose a passkey and approve its creation in your browser.";
            const registration = await navigator.credentials.create({
                signal: controller.signal,
                publicKey: {
                    rp: {id: CONFIG.rp, name: "reVault local Profiles"},
                    user: {
                        id: from64(CONFIG.userId),
                        name: "reVault-" + CONFIG.userId,
                        displayName: "reVault local Profile credential"
                    },
                    challenge: from64(challenge),
                    pubKeyCredParams: [{type: "public-key", alg: -7}],
                    excludeCredentials: ids.map(descriptor),
                    authenticatorSelection: {
                        residentKey: "required",
                        requireResidentKey: true,
                        userVerification: "required"
                    },
                    attestation: "none",
                    timeout: 120000,
                    extensions: {prf: {eval: {first: salt}}}
                }
            });
            const prf = registration.getClientExtensionResults().prf;
            if (!prf || prf.enabled !== true) {
                status.textContent = "This authenticator does not support the required PRF extension.";
                throw new Error("no-prf");
            }
            // Registration PRF output is unnecessary; wipe if provided.
            if (prf.results?.first) new Uint8Array(prf.results.first).fill(0);
            const step = await post({
                kind: "register", id: to64(registration.rawId),
                clientData: to64(registration.response.clientDataJSON),
                attestation: to64(registration.response.attestationObject), prfEnabled: true
            });
            token = step.token;
            if (controller.signal.aborted || finished) {
                // The cancel click could race the registration POST; consume
                // the new step token as cancellation, not an assertion.
                finished = false;
                await closeRequest();
                return;
            }
            challenge = step.challenge;
            ids = [step.id];
            status.textContent = "Now verify the newly registered credential. It must provide a repeatable PRF secret.";
        }
        const assertion = await navigator.credentials.get({
            signal: controller.signal,
            publicKey: {
                rpId: CONFIG.rp,
                challenge: from64(challenge),
                allowCredentials: ids.map(descriptor),
                userVerification: "required",
                timeout: 120000,
                extensions: {prf: {eval: {first: salt}}}
            }
        });
        const prf = assertion.getClientExtensionResults().prf?.results?.first;
        if (!prf || prf.byteLength !== 32) throw new Error("no-prf");
        let reply;
        try {
            if (controller.signal.aborted || finished) {
                await closeRequest();
                return;
            }
            // This is the irreversible approval boundary. Disable Cancel
            // synchronously before the authenticated final POST is dispatched;
            // closing the tab or losing the response cannot revoke an approval
            // already accepted by the native process.
            finalSubmitted = true;
            cancel.disabled = true;
            status.textContent = "Submitting passkey approval to reVault. This submission cannot be cancelled from the browser; check the original reVault terminal.";
            reply = await post({
                kind: "assert", id: to64(assertion.rawId),
                clientData: to64(assertion.response.clientDataJSON),
                authData: to64(assertion.response.authenticatorData),
                signature: to64(assertion.response.signature), prf: to64(prf)
            });
        } finally {
            // JS strings and browser/provider memory are not reliably erasable.
            // Minimise retention of mutable PRF bytes; never log or persist them.
            new Uint8Array(prf).fill(0);
            salt.fill(0);
        }
        finished = true;
        token = "";
        cancel.disabled = true;
        status.textContent = CONFIG.enrol
            ? "Verified. Type this confirmation code into the original reVault terminal: " + reply.confirmation
            : "Verified. Return to reVault; you may close this tab.";
    } catch (error) {
        if (finalSubmitted) {
            // A transport failure after submission is ambiguous. The native
            // process might have accepted and consumed the approval already.
            finished = true;
            token = "";
            status.textContent = "The browser could not confirm the submission's outcome. Check the original reVault terminal; the approval may already have been accepted.";
        } else if (!finished) {
            const unsupported = error && error.message === "no-prf";
            await closeRequest();
            status.textContent = unsupported
                ? "This passkey provider cannot return the required 32-byte PRF. Nothing was enrolled or unlocked."
                : "The browser approval was cancelled, unavailable or rejected before final submission. Nothing was enrolled or unlocked.";
        }
        cancel.disabled = true;
    }
});
