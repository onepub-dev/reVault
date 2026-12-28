// Deterministic state-machine regression against the bundled JS itself.
// No browser account, native credential or network. Pause POSTs to prove
// exact cancellation ordering and the authenticated pairing boundary.
import assert from "node:assert/strict";
import {readFile} from "node:fs/promises";
import {runInNewContext} from "node:vm";
const source=await readFile(new URL("../src/browser_page.js",import.meta.url),"utf8");
const defer=()=>{let resolve,reject;const promise=new Promise((r,j)=>{resolve=r;reject=j});return {promise,resolve,reject}};
const tick=()=>new Promise(resolve=>setImmediate(resolve));
const waitFor=async condition=>{for(let i=0;i<20;i++){if(condition())return;await tick()}assert.fail("mock UI did not reach expected state")};
const syntheticCode="ABCDEFGHJKLMNPQR";

async function fixture(pairImmediately=true){
    const elements=new Map();
    for(const name of ["status","approve","cancel","pair","pair-code","pairing","approval","description","ancestry"]){
        const callbacks=new Map();
        elements.set(name,{disabled:name==="approve",hidden:name==="approval",value:"",textContent:"",callbacks,addEventListener:(event,fn)=>callbacks.set(event,fn)});
    }
    const assertion=defer(), final=defer(), pairing=defer(), calls=[], pairCalls=[];
    const prf=new Uint8Array(32).fill(8);
    const origin="http://session-0123456789abcdef0123456789abcdef.revault.localhost:12345";
    const config={
        origin,rp:"revault.localhost",profile:"synthetic",operation:"verify",
        target:null,ancestry:"test caller",enrol:false,ids:["AQ"],challenge:"AA",
        salt:"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",token:"synthetic-one-time-token"
    };
    const env={
        document:{getElementById:name=>elements.get(name)},
        isSecureContext:true,location:{origin,hostname:"session-0123456789abcdef0123456789abcdef.revault.localhost"},window:{PublicKeyCredential:class{}},
        navigator:{credentials:{get:()=>assertion.promise}},
        fetch:(path,options)=>{
            if (path==="/pair") {
                assert.equal(JSON.parse(options.body).code,syntheticCode);
                assert.equal(options.headers["X-ReVault-Token"],undefined);
                pairCalls.push(path);
                return pairing.promise;
            }
            const kind=JSON.parse(options.body).kind;
            calls.push(kind);
            if(kind==="assert")return final.promise;
            assert.equal(kind,"cancel");
            return Promise.resolve({ok:true,json:async()=>({})});
        },
        AbortController,Uint8Array,atob,btoa
    };
    runInNewContext(source,env);
    // Programmatic early Approve cannot start WebAuthn without pairing.
    await elements.get("approve").callbacks.get("click")();
    assert.deepEqual(calls,[]);
    assert.equal(elements.get("description").textContent,"");
    elements.get("pair-code").value=syntheticCode;
    const pairPending=elements.get("pair").callbacks.get("click")();
    assert.equal(elements.get("pair-code").value,"");
    assert.deepEqual(pairCalls,["/pair"]);
    if(pairImmediately){
        pairing.resolve({ok:true,json:async()=>config});
        await pairPending;
        assert.equal(elements.get("approval").hidden,false);
        assert.match(elements.get("description").textContent,/synthetic/);
    }
    const validAssertion={
        rawId:new Uint8Array([1]).buffer,
        response:{clientDataJSON:new Uint8Array([2]).buffer,authenticatorData:new Uint8Array([3]).buffer,signature:new Uint8Array([4]).buffer},
        getClientExtensionResults:()=>({prf:{results:{first:prf.buffer}}})
    };
    return {
        status:elements.get("status"),cancel:elements.get("cancel"),calls,assertion,final,validAssertion,prf,pairPending,pairing,config,
        click:()=>elements.get("approve").callbacks.get("click")(),
        cancelClick:()=>elements.get("cancel").callbacks.get("click")()
    };
}

for(const networkError of [false,true]){
    const f=await fixture();
    const pending=f.click();
    f.assertion.resolve(f.validAssertion);
    await waitFor(()=>f.calls.length===1);
    assert.deepEqual(f.calls,["assert"]);
    assert.equal(f.cancel.disabled,true);
    assert.match(f.status.textContent,/cannot be cancelled/);
    // Even programmatic/queued events cannot send a cancellation after the
    // approval boundary or overwrite the outcome.
    f.cancelClick();
    assert.deepEqual(f.calls,["assert"]);
    assert.match(f.status.textContent,/cannot be cancelled/);
    if(networkError)f.final.reject(new Error("synthetic transport error"));
    else f.final.resolve({ok:true,json:async()=>({})});
    await pending;
    assert.deepEqual(f.calls,["assert"]);
    assert.equal(f.cancel.disabled,true);
    assert.ok(f.prf.every(x=>x===0),"mutable PRF zeroed");
    assert.match(f.status.textContent,networkError?/approval may already have been accepted/:/^Verified\./);
    assert.doesNotMatch(f.status.textContent,/Nothing was enrolled or unlocked|Cancelled/);
}
const before=await fixture();
const pending=before.click();
before.cancelClick();
await waitFor(()=>before.calls.length===1);
assert.deepEqual(before.calls,["cancel"]);
// Simulate a late resolved authenticator promise even after AbortController.
before.assertion.resolve(before.validAssertion);
await pending;
assert.deepEqual(before.calls,["cancel"]);
assert.ok(before.prf.every(x=>x===0));
assert.match(before.status.textContent,/Cancelled/);

const prePair=await fixture(false);
prePair.cancelClick();
assert.deepEqual(prePair.calls,[]);
prePair.pairing.resolve({ok:true,json:async()=>prePair.config});
await prePair.pairPending;
assert.deepEqual(prePair.calls,["cancel"]);
assert.match(prePair.status.textContent,/Cancelled/);
console.log("4 deterministic browser pairing/cancellation-boundary regressions passed");
