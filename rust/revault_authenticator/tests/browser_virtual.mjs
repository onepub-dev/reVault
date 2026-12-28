// This opt-in integration test uses ONLY a fresh headless Chrome virtual
// authenticator. No browser account, real passkey, OS keyring or user profile.
import {spawn} from "node:child_process";
import {mkdtemp,readFile,rm} from "node:fs/promises";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {createInterface} from "node:readline";
const home=await mkdtemp(join(tmpdir(),"revault-chrome-virtual-"));
let child, ws;
const pause=ms=>new Promise(resolve=>setTimeout(resolve,ms));
try {
    child=spawn(process.env.REVAULT_VIRTUAL_CHROME||"google-chrome",[
        "--headless=new","--no-first-run","--no-default-browser-check",
        "--disable-sync","--disable-background-networking","--disable-component-update",
        "--disable-default-apps","--disable-extensions","--remote-debugging-port=0",
        "--user-data-dir="+home,"about:blank"
    ],{stdio:["ignore","ignore","pipe"]});
    // Startup occurs before any credential request. Keep only bounded,
    // classified diagnostics; never log Chrome stderr, paths or page data.
    let starting=true,startupError,diagnostic="";
    const startupStatus=new Set();
    const closed=new Promise(resolve=>child.once("close",resolve));
    child.on("error",error=>{startupError=error.code||"unknown"});
    child.stderr.on("data",data=>{
        if(!starting)return;
        diagnostic=(diagnostic+data.toString()).slice(-4096);
        if(/No usable sandbox|namespace sandbox|Failed to move to new namespace|Running as root without --no-sandbox/i.test(diagnostic))startupStatus.add("sandbox unavailable");
        if(/error while loading shared libraries|cannot open shared object file/i.test(diagnostic))startupStatus.add("missing shared library");
        if(/Permission denied|Operation not permitted/i.test(diagnostic))startupStatus.add("OS permission failure");
        if(/DevTools listening/i.test(diagnostic))startupStatus.add("DevTools announced");
    });
    let port;
    for(let i=0;i<300;i++){
        if(startupError||child.exitCode!==null||child.signalCode!==null)break;
        try {
            const value=(await readFile(join(home,"DevToolsActivePort"),"utf8")).split("\n")[0];
            if(/^[0-9]+$/.test(value)&&Number(value)>0&&Number(value)<=65535){port=value;break}
        } catch {}
        await pause(100);
    }
    if(!port&&(startupError||child.exitCode!==null||child.signalCode!==null))
        await Promise.race([closed,pause(500)]);
    starting=false;diagnostic="";
    if(!port) throw new Error("isolated Chrome did not start (spawn="+(startupError||"ok")+", exit="+child.exitCode+", signal="+child.signalCode+", diagnostics="+([...startupStatus].join(", ")||"none")+")");
    const tabs=await (await fetch("http://127.0.0.1:"+port+"/json/list")).json();
    const page=tabs.find(tab=>tab.type==="page");
    ws=new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((resolve,reject)=>{ws.onopen=resolve;ws.onerror=reject});
    let seq=0;
    const pending=new Map();
    ws.onmessage=event=>{
        const msg=JSON.parse(event.data);
        if(pending.has(msg.id)){
            const [resolve,reject]=pending.get(msg.id);
            pending.delete(msg.id);
            msg.error?reject(new Error("DevTools operation failed")):resolve(msg.result);
        }
    };
    const call=(method,params={})=>new Promise((resolve,reject)=>{
        const id=++seq;pending.set(id,[resolve,reject]);ws.send(JSON.stringify({id,method,params}));
    });
    await call("WebAuthn.enable");
    await call("WebAuthn.addVirtualAuthenticator",{options:{
        protocol:"ctap2",ctap2Version:"ctap2_1",transport:"usb",
        hasResidentKey:true,hasUserVerification:true,isUserVerified:true,
        automaticPresenceSimulation:true,hasPrf:true
    }});
    console.log("READY");
    const lines=createInterface({input:process.stdin,crlfDelay:Infinity});
    for await(const line of lines){
        // Private test-process pipe only. A synthetic pairing code is never
        // printed, placed in argv/URL or written to a file.
        const {url,code,confirm=false}=JSON.parse(line);
        if(!/^http:\/\/session-[a-f0-9]{32}\.revault\.localhost:[0-9]+$/.test(url)
            || !/^[ABCDEFGHJKLMNPQRSTUVWXYZ23456789]{16}$/.test(code))throw Error("unexpected test pairing request");
        await call("Page.navigate",{url});
        let pairedReady=false;
        for(let i=0;i<100;i++){
            try {
                // Keep executable JavaScript constant; the origin and pairing
                // code are CDP values, never interpolated into a script.
                const {result:global}=await call("Runtime.evaluate",{expression:"globalThis"});
                try {
                    const p=await call("Runtime.callFunctionOn",{
                        objectId:global.objectId,returnByValue:true,
                        functionDeclaration:"function(expectedOrigin, pairingCode) { const e=document.getElementById('pair-code'); if(!e||!isSecureContext||location.origin!==expectedOrigin)return false; e.value=pairingCode;document.getElementById('pair').click();return true; }",
                        arguments:[{value:url},{value:code}]
                    });
                    pairedReady=p.result.value;
                } finally {
                    await call("Runtime.releaseObject",{objectId:global.objectId});
                }
                if(pairedReady)break;
            } catch {}
            await pause(100);
        }
        if(!pairedReady)throw Error("isolated generic page did not load as secure context");
        let point;
        for(let i=0;i<100;i++){
            try {
                const p=await call("Runtime.evaluate",{returnByValue:true,expression:`(()=>{const e=document.getElementById("approve"); if(!e||e.disabled||document.getElementById("approval").hidden)return null;const r=e.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};})()`});
                point=p.result.value;if(point)break;
            } catch {}
            await pause(100);
        }
        if(!point)throw Error("isolated browser pairing did not succeed");
        for(const type of ["mousePressed","mouseReleased"]) await call("Input.dispatchMouseEvent",{type,x:point.x,y:point.y,button:"left",clickCount:1});
        let verified=false;
        for(let i=0;i<600;i++){
            const result=await call("Runtime.evaluate",{returnByValue:true,expression:`document.getElementById("status")?.textContent.startsWith("Verified.")`});
            if(result.result.value){verified=true;break}
            await pause(100);
        }
        if(!verified)throw Error("virtual browser did not complete verified PRF");
        // Normally return only verified-state bit. For the real CLI PTY
        // regression, retrieve the PUBLIC final matching code (not pairing
        // code, credential, token, PRF or recovery secret) on a private pipe.
        if(confirm){
            const result=await call("Runtime.evaluate",{returnByValue:true,expression:`document.getElementById("status").textContent.match(/([A-F0-9]{8})$/)?.[1] || null`});
            if(!/^[A-F0-9]{8}$/.test(result.result.value))throw Error("public terminal confirmation missing");
            console.log("CONFIRM "+result.result.value);
        }
        console.log("VERIFIED");
    }
} catch(error){
    // Errors deliberately omit CDP response bodies and page contents.
    console.error("Disposable virtual-browser test failed:",error.message);
    process.exitCode=1;
} finally{
    ws?.close();
    const running=()=>child?.pid && child.exitCode===null && child.signalCode===null;
    if(running()){
        const exited=new Promise(resolve=>child.once("exit",resolve));
        child.kill("SIGTERM");
        await Promise.race([exited,pause(3000)]);
        if(running()){
            child.kill("SIGKILL");
            await exited;
        }
    }
    // A Chromium subprocess may finish its disposable profile writes just
    // after the main process exits. Retry transient removal races, but still
    // fail the fixture if cleanup cannot be completed.
    await rm(home,{recursive:true,force:true,maxRetries:10,retryDelay:100});
}
