package dev.rustyhome;

import java.nio.charset.StandardCharsets;
import java.util.Arrays;

/**
 * Host test for {@link BackupCrypto} — the same source file that
 * ships in the APK, compiled and run on a desktop JDK (the class
 * has no Android imports by design). No test framework: the app
 * has no dependencies, and this stays out of the Gradle source
 * sets so it never affects the APK build.
 *
 * <p>Run from the repo root:
 * <pre>
 *   javac -d /tmp/rh-test \
 *     android/app/src/main/java/dev/rustyhome/BackupCrypto.java \
 *     android/tools/BackupCryptoTest.java
 *   java -cp /tmp/rh-test dev.rustyhome.BackupCryptoTest
 * </pre>
 * Exits non-zero on the first failed check. Note the round trips
 * run the real 600k-iteration PBKDF2, so this takes a few seconds.
 */
public final class BackupCryptoTest {
    private static int checks;

    private BackupCryptoTest() {}

    private static void check(boolean condition, String name) {
        checks++;
        if (!condition) {
            System.err.println("FAIL: " + name);
            System.exit(1);
        }
        System.out.println("ok: " + name);
    }

    private static BackupCrypto.CryptoException.Kind kindOf(
            byte[] envelope, char[] passphrase) {
        try {
            BackupCrypto.decrypt(envelope, passphrase);
            return null;
        } catch (BackupCrypto.CryptoException e) {
            return e.kind;
        }
    }

    public static void main(String[] args) throws Exception {
        byte[] plain = "{\"layout\":[1,2,3]}".getBytes(StandardCharsets.UTF_8);
        // Non-ASCII passphrase: UTF-8 derivation must round-trip.
        char[] pass = "zażółć-gęślą-jaźń-42".toCharArray();

        byte[] envelope = BackupCrypto.encrypt(plain, pass);
        check(BackupCrypto.isEncrypted(envelope), "envelope has magic");
        check(!Arrays.equals(envelope, plain), "envelope is not plaintext");
        check(Arrays.equals(BackupCrypto.decrypt(envelope, pass), plain),
                "round trip (non-ASCII passphrase)");

        // Random salt/IV: same input encrypts differently each time.
        byte[] again = BackupCrypto.encrypt(plain, pass);
        check(!Arrays.equals(envelope, again), "salt/IV are random per backup");
        check(Arrays.equals(BackupCrypto.decrypt(again, pass), plain),
                "second envelope also decrypts");

        // Empty plaintext is legal at this layer (bridge caps apply
        // above); the tag still authenticates.
        byte[] empty = BackupCrypto.encrypt(new byte[0], pass);
        check(BackupCrypto.decrypt(empty, pass).length == 0, "empty payload");

        // Wrong passphrase: clean error kind, no partial plaintext.
        check(kindOf(envelope, "wrong-passphrase".toCharArray())
                        == BackupCrypto.CryptoException.Kind.WRONG_PASSPHRASE_OR_CORRUPT,
                "wrong passphrase refused");

        // Tampered ciphertext, salt and iteration count all fail
        // authentication (header is GCM AAD).
        byte[] tampered = envelope.clone();
        tampered[tampered.length - 1] ^= 1;
        check(kindOf(tampered, pass)
                        == BackupCrypto.CryptoException.Kind.WRONG_PASSPHRASE_OR_CORRUPT,
                "tampered ciphertext refused");
        byte[] tamperedSalt = envelope.clone();
        tamperedSalt[11] ^= 1; // first salt byte
        check(kindOf(tamperedSalt, pass)
                        == BackupCrypto.CryptoException.Kind.WRONG_PASSPHRASE_OR_CORRUPT,
                "tampered salt refused");
        byte[] downgraded = envelope.clone();
        downgraded[6] = 0; downgraded[7] = 0; downgraded[8] = 0; downgraded[9] = 1;
        check(kindOf(downgraded, pass)
                        == BackupCrypto.CryptoException.Kind.WRONG_PASSPHRASE_OR_CORRUPT,
                "downgraded iteration count refused");

        // Truncation and non-envelope input.
        check(kindOf(Arrays.copyOf(envelope, envelope.length - 4), pass)
                        == BackupCrypto.CryptoException.Kind.WRONG_PASSPHRASE_OR_CORRUPT,
                "truncated envelope refused");
        check(kindOf(plain, pass)
                        == BackupCrypto.CryptoException.Kind.NOT_ENCRYPTED,
                "plaintext is not an envelope");
        check(kindOf(new byte[0], pass)
                        == BackupCrypto.CryptoException.Kind.NOT_ENCRYPTED,
                "empty input is not an envelope");

        // Future version is reported distinctly from corruption.
        byte[] future = envelope.clone();
        future[4] = 99;
        check(kindOf(future, pass)
                        == BackupCrypto.CryptoException.Kind.UNSUPPORTED_VERSION,
                "future version reported");

        // Passphrase policy on encrypt; decrypt stays permissive
        // about length (only emptiness is refused there).
        try {
            BackupCrypto.encrypt(plain, "short".toCharArray());
            check(false, "short passphrase refused on encrypt");
        } catch (BackupCrypto.CryptoException e) {
            check(e.kind == BackupCrypto.CryptoException.Kind.WEAK_PASSPHRASE,
                    "short passphrase refused on encrypt");
        }
        try {
            BackupCrypto.encrypt(plain, new char[0]);
            check(false, "empty passphrase refused on encrypt");
        } catch (BackupCrypto.CryptoException e) {
            check(e.kind == BackupCrypto.CryptoException.Kind.EMPTY_PASSPHRASE,
                    "empty passphrase refused on encrypt");
        }
        check(kindOf(envelope, new char[0])
                        == BackupCrypto.CryptoException.Kind.EMPTY_PASSPHRASE,
                "empty passphrase refused on decrypt");

        System.out.println("BackupCryptoTest: all " + checks + " checks passed");
    }
}
