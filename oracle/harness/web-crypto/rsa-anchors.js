(async () => {
    if (!isSecureContext) throw new Error('requires secure context');
    const s=crypto.subtle, hash='SHA-256';
    const key=await s.generateKey({name:'RSA-PSS',hash,modulusLength:2048,publicExponent:new Uint8Array([1,0,1])},true,['sign','verify']);
    const privateDer=await s.exportKey('pkcs8',key.privateKey), publicDer=await s.exportKey('spki',key.publicKey);
    const message=new TextEncoder().encode('Manganese Web Crypto RSA anchor');
    const label=new Uint8Array([0,255,1,128]);
    const pss=await s.sign({name:'RSA-PSS',saltLength:20},key.privateKey,message);
    const v15=await s.importKey('pkcs8',privateDer,{name:'RSASSA-PKCS1-v1_5',hash},false,['sign']);
    const pkcs1=await s.sign('RSASSA-PKCS1-v1_5',v15,message);
    const oaep=await s.importKey('spki',publicDer,{name:'RSA-OAEP',hash},false,['encrypt']);
    const encrypted=await s.encrypt({name:'RSA-OAEP',label},oaep,message);
    const hex=(bytes)=>Array.from(new Uint8Array(bytes), b=>b.toString(16).padStart(2,'0')).join('');
    return {pkcs8:hex(privateDer), spki:hex(publicDer), message:hex(message), label:hex(label),
        pss:hex(pss), pkcs1:hex(pkcs1), oaep:hex(encrypted)};
})()
