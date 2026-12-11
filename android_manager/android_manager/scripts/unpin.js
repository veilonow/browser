// Veilo Browser — universal certificate-pinning and root-detection bypass.
// Injected by frida_service into an app the user chose to inspect, so the app accepts the
// inspector's certificate (already trusted at the system level) and keeps running on a rooted
// emulator. Each hook is wrapped so one missing class never stops the others.
//
// Scope: this runs only inside the one app the user launched from Veilo, on their own emulator.

'use strict';

function tell(msg) {
    send({ type: 'unpin', msg: msg });
}

function tryHook(label, fn) {
    try {
        fn();
        tell('hooked: ' + label);
    } catch (e) {
        // A class an app doesn't use is expected to be absent — report only unexpected errors.
        if (('' + e).indexOf('ClassNotFoundException') === -1 && ('' + e).indexOf('not found') === -1) {
            tell('skip ' + label + ': ' + e);
        }
    }
}

// ---------------- Java / ART layer ----------------

function hookJava() {
    // Replace every app TrustManager with one that accepts any chain.
    tryHook('SSLContext.init (custom TrustManager)', function () {
        var X509TrustManager = Java.use('javax.net.ssl.X509TrustManager');
        var SSLContext = Java.use('javax.net.ssl.SSLContext');
        var TrustManager = Java.registerClass({
            name: 'com.veilo.TrustAll',
            implements: [X509TrustManager],
            methods: {
                checkClientTrusted: function () {},
                checkServerTrusted: function () {},
                getAcceptedIssuers: function () { return []; },
            },
        });
        var inits = SSLContext.init.overload(
            '[Ljavax.net.ssl.KeyManager;', '[Ljavax.net.ssl.TrustManager;', 'java.security.SecureRandom');
        inits.implementation = function (km, tm, sr) {
            inits.call(this, km, [TrustManager.$new()], sr);
        };
    });

    // Android platform trust manager (Conscrypt): the chain-check methods apps can't override.
    tryHook('TrustManagerImpl.verifyChain', function () {
        var TMI = Java.use('com.android.org.conscrypt.TrustManagerImpl');
        TMI.verifyChain.implementation = function (untrusted, trustAnchor, host, clientAuth, ocsp, tlsSct) {
            return untrusted;
        };
    });
    tryHook('TrustManagerImpl.checkTrustedRecursive', function () {
        var TMI = Java.use('com.android.org.conscrypt.TrustManagerImpl');
        var ArrayList = Java.use('java.util.ArrayList');
        TMI.checkTrustedRecursive.implementation = function () {
            return ArrayList.$new();
        };
    });

    // Hostname verifiers.
    tryHook('HostnameVerifier.verify', function () {
        var OkHostnameVerifier = Java.use('okhttp3.internal.tls.OkHostnameVerifier');
        OkHostnameVerifier.verify.overload('java.lang.String', 'javax.net.ssl.SSLSession').implementation = function () {
            return true;
        };
    });
    tryHook('HttpsURLConnection.setDefaultHostnameVerifier', function () {
        var HUC = Java.use('javax.net.ssl.HttpsURLConnection');
        HUC.setDefaultHostnameVerifier.implementation = function () {};
        HUC.setSSLSocketFactory.implementation = function () {};
    });

    // OkHttp certificate pinning.
    tryHook('okhttp3.CertificatePinner.check', function () {
        var CP = Java.use('okhttp3.CertificatePinner');
        CP.check.overload('java.lang.String', 'java.util.List').implementation = function () {};
        try { CP.check.overload('java.lang.String', '[Ljava.security.cert.Certificate;').implementation = function () {}; } catch (e) {}
        try {
            CP.check$okhttp.overload('java.lang.String', 'kotlin.jvm.functions.Function0').implementation = function () {};
        } catch (e) {}
    });

    // WebView: proceed past certificate errors.
    tryHook('WebViewClient.onReceivedSslError', function () {
        var WVC = Java.use('android.webkit.WebViewClient');
        WVC.onReceivedSslError.implementation = function (view, handler, error) {
            handler.proceed();
        };
    });

    // TrustKit (if present).
    tryHook('TrustKit OkHttp3Helper', function () {
        var PinningValidator = Java.use('com.datatheorem.android.trustkit.pinning.PinningTrustManager');
        PinningValidator.checkServerTrusted.implementation = function () {};
    });

    // Appmattus / network-security-config style pinning interceptor (common library).
    tryHook('Appmattus CertificateTransparencyInterceptor', function () {
        var I = Java.use('com.appmattus.certificatetransparency.internal.verifier.CertificateTransparencyInterceptor');
        I.intercept.implementation = function (chain) {
            return chain.proceed(chain.request());
        };
    });
}

// ---------------- Native / boringssl layer ----------------

function hookNative() {
    // Apps using native TLS (Flutter, Cronet, custom) pin via boringssl's custom-verify callback.
    // Replacing the callback with one that returns ssl_verify_ok (0) defeats it.
    ['libssl.so', 'libmonochrome.so', 'libflutter.so', 'libcronet.so'].forEach(function (lib) {
        ['SSL_CTX_set_custom_verify', 'SSL_set_custom_verify'].forEach(function (sym) {
            var addr = Module.findExportByName(lib, sym);
            if (!addr) return;
            tryHook('native ' + sym + ' in ' + lib, function () {
                Interceptor.replace(addr, new NativeCallback(function (ssl, mode, callback) {
                    var ok = new NativeCallback(function () { return 0; }, 'int', ['pointer', 'pointer']);
                    var real = new NativeFunction(addr, 'void', ['pointer', 'int', 'pointer']);
                    real(ssl, 0 /* SSL_VERIFY_NONE */, ok);
                }, 'void', ['pointer', 'int', 'pointer']));
            });
        });
        var getv = Module.findExportByName(lib, 'SSL_get_verify_result');
        if (getv) {
            tryHook('native SSL_get_verify_result in ' + lib, function () {
                Interceptor.replace(getv, new NativeCallback(function () { return 0; /* X509_V_OK */ }, 'long', ['pointer']));
            });
        }
    });
}

// ---------------- Root-detection bypass ----------------

function hookRoot() {
    // Common file-existence checks for su / Magisk / test-keys.
    tryHook('File.exists (su/magisk paths)', function () {
        var File = Java.use('java.io.File');
        var paths = ['su', 'magisk', 'supersu', 'busybox', 'xposed', '/sbin/su', '/system/xbin/su', '/system/bin/su'];
        File.exists.implementation = function () {
            var p = ('' + this.getAbsolutePath()).toLowerCase();
            for (var i = 0; i < paths.length; i++) {
                if (p.indexOf(paths[i]) !== -1) return false;
            }
            return this.exists.call(this);
        };
    });

    // Runtime.exec("su" / "which su" / "id").
    tryHook('Runtime.exec (su)', function () {
        var Runtime = Java.use('java.lang.Runtime');
        var bad = ['su', 'which', 'busybox', 'magisk'];
        function looksLikeRootCheck(s) {
            s = ('' + s).toLowerCase();
            for (var i = 0; i < bad.length; i++) if (s.indexOf(bad[i]) !== -1) return true;
            return false;
        }
        Runtime.exec.overload('java.lang.String').implementation = function (cmd) {
            if (looksLikeRootCheck(cmd)) throw Java.use('java.io.IOException').$new('no su');
            return this.exec(cmd);
        };
        Runtime.exec.overload('[Ljava.lang.String;').implementation = function (cmd) {
            if (cmd && cmd.length && looksLikeRootCheck(cmd[0])) throw Java.use('java.io.IOException').$new('no su');
            return this.exec(cmd);
        };
    });

    // RootBeer, the most common root-check library.
    tryHook('RootBeer.isRooted', function () {
        var RB = Java.use('com.scottyab.rootbeer.RootBeer');
        ['isRooted', 'isRootedWithoutBusyBoxCheck', 'checkForBinary', 'detectRootManagementApps',
         'detectPotentiallyDangerousApps', 'checkForSuBinary', 'checkForDangerousProps',
         'checkForRWPaths', 'detectTestKeys', 'checkSuExists', 'checkForMagiskBinary'].forEach(function (m) {
            try { RB[m].overloads.forEach(function (o) { o.implementation = function () { return false; }; }); } catch (e) {}
        });
    });

    // Build tags "test-keys".
    tryHook('Build.TAGS', function () {
        var Build = Java.use('android.os.Build');
        Build.TAGS.value = 'release-keys';
    });
}

function main() {
    hookNative();
    Java.perform(function () {
        hookJava();
        hookRoot();
        tell('ready: pinning and root checks neutralised');
    });
}

setImmediate(main);
