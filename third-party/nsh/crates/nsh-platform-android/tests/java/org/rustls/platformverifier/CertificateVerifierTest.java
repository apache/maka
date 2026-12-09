package org.rustls.platformverifier;

import java.security.cert.CertPathValidatorException;
import java.security.cert.CertPathValidatorException.BasicReason;

/**
 * Coverage for what a failed revocation check means. Plain JDK: the verifier
 * compiles against the SDK's android.jar, whose stubs load without a device as
 * long as no Android API runs:
 *
 * <pre>
 * javac -cp $ANDROID_HOME/platforms/android-35/android.jar -d target/java-tests \
 *   crates/nsh-platform-android/java/org/rustls/platformverifier/CertificateVerifier.java \
 *   crates/nsh-platform-android/tests/java/org/rustls/platformverifier/CertificateVerifierTest.java
 * java -cp target/java-tests:$ANDROID_HOME/platforms/android-35/android.jar \
 *   org.rustls.platformverifier.CertificateVerifierTest
 * </pre>
 */
public final class CertificateVerifierTest {
    // CertificateVerifier's status codes (and the Rust definition's).
    private static final int OK = 0;
    private static final int REVOKED = 4;

    public static void main(String[] args) {
        // What Android's PKIXRevocationChecker throws for a certificate that
        // names no OCSP responder (Let's Encrypt's since 2025) once its CRL
        // could not be fetched: no reason given.
        check("a certificate without an OCSP responder is not revoked",
                CertificateVerifier.revocationStatus(new CertPathValidatorException(
                        "Certificate does not specify OCSP responder", null, null, -1)) == OK);
        check("a status the checker could not determine is not revoked",
                CertificateVerifier.revocationStatus(new CertPathValidatorException(
                        "Could not determine revocation status", null, null, -1,
                        BasicReason.UNDETERMINED_REVOCATION_STATUS)) == OK);
        check("a certificate the checker found revoked is revoked",
                CertificateVerifier.revocationStatus(new CertPathValidatorException(
                        "Certificate has been revoked", null, null, -1,
                        BasicReason.REVOKED)) == REVOKED);
        System.out.println("CertificateVerifierTest: ok");
    }

    private static void check(String what, boolean ok) {
        if (!ok) throw new AssertionError(what);
    }
}
