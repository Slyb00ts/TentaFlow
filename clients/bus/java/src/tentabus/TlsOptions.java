package tentabus;

import java.io.IOException;
import java.io.InputStream;
import java.net.Socket;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.security.cert.Certificate;
import java.security.cert.CertificateException;
import java.security.cert.CertificateFactory;
import java.security.cert.X509Certificate;
import java.util.Collection;
import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLEngine;
import javax.net.ssl.TrustManager;
import javax.net.ssl.TrustManagerFactory;
import javax.net.ssl.X509ExtendedTrustManager;

/**
 * How the client verifies the node's TLS certificate. Nodes serve HTTPS with a
 * certificate that is usually self-signed, so the default JDK trust store
 * rejects it (PKIX path building failed).
 *
 * <ul>
 *   <li>{@link #defaults()}: the JDK's own trust store.</li>
 *   <li>{@link #caFile(String)}: trust exactly the certificates in a PEM file
 *       (a CA, or the node's self-signed certificate itself). The certificate
 *       must name the host used in the URL.</li>
 *   <li>{@link #insecure()}: DEVELOPMENT ONLY. Accepts any certificate for any
 *       host; offers no protection against an attacker in the network path.</li>
 * </ul>
 */
public final class TlsOptions {
    private final String caFile;
    private final boolean insecure;

    private TlsOptions(String caFile, boolean insecure) {
        this.caFile = caFile;
        this.insecure = insecure;
    }

    public static TlsOptions defaults() {
        return new TlsOptions(null, false);
    }

    public static TlsOptions caFile(String pemPath) {
        if (pemPath == null || pemPath.isEmpty()) throw new IllegalArgumentException("empty CA file path");
        return new TlsOptions(pemPath, false);
    }

    /** DEVELOPMENT ONLY: no certificate or host name verification at all. */
    public static TlsOptions insecure() {
        return new TlsOptions(null, true);
    }

    /** The options an example derives from TENTABUS_CA_FILE / TENTABUS_INSECURE (either may be null). */
    public static TlsOptions fromEnvironment(String caFile, String insecure) {
        if (insecure != null && insecure.equals("1")) return insecure();
        if (caFile != null && !caFile.isEmpty()) return caFile(caFile);
        return defaults();
    }

    public String caFilePath() {
        return caFile;
    }

    public boolean isInsecure() {
        return insecure;
    }

    /** Null for {@link #defaults()} (the HttpClient then uses the JDK default). */
    SSLContext sslContext() {
        try {
            if (insecure) {
                SSLContext ctx = SSLContext.getInstance("TLS");
                ctx.init(null, new TrustManager[] {new TrustAll()}, null);
                return ctx;
            }
            if (caFile == null) return null;
            KeyStore store = KeyStore.getInstance(KeyStore.getDefaultType());
            store.load(null, null);
            Collection<? extends Certificate> certs;
            try (InputStream in = Files.newInputStream(Path.of(caFile))) {
                certs = CertificateFactory.getInstance("X.509").generateCertificates(in);
            }
            if (certs.isEmpty()) throw new CertificateException("no certificate in " + caFile);
            int n = 0;
            for (Certificate c : certs) store.setCertificateEntry("ca-" + n++, c);
            TrustManagerFactory tmf = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm());
            tmf.init(store);
            SSLContext ctx = SSLContext.getInstance("TLS");
            ctx.init(null, tmf.getTrustManagers(), null);
            return ctx;
        } catch (IOException | GeneralSecurityException | RuntimeException e) {
            throw TentaBusException.local("client_tls_config",
                    "cannot load the CA file '" + caFile + "': " + e.getMessage(), e);
        }
    }

    /** Trusts everything and checks no host name (the engine-aware overloads skip identification too). */
    private static final class TrustAll extends X509ExtendedTrustManager {
        @Override
        public void checkClientTrusted(X509Certificate[] chain, String authType) { }

        @Override
        public void checkServerTrusted(X509Certificate[] chain, String authType) { }

        @Override
        public void checkClientTrusted(X509Certificate[] chain, String authType, Socket socket) { }

        @Override
        public void checkServerTrusted(X509Certificate[] chain, String authType, Socket socket) { }

        @Override
        public void checkClientTrusted(X509Certificate[] chain, String authType, SSLEngine engine) { }

        @Override
        public void checkServerTrusted(X509Certificate[] chain, String authType, SSLEngine engine) { }

        @Override
        public X509Certificate[] getAcceptedIssuers() {
            return new X509Certificate[0];
        }
    }
}
