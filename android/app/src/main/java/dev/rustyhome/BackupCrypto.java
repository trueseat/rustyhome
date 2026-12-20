package dev.rustyhome;

import java.nio.charset.StandardCharsets;
import java.security.SecureRandom;
import java.util.Arrays;

import javax.crypto.Cipher;
import javax.crypto.Mac;
import javax.crypto.spec.GCMParameterSpec;
import javax.crypto.spec.SecretKeySpec;

/**
 * Passphrase encryption for layout backups: AES-256-GCM with a key
 * derived by PBKDF2-HMAC-SHA256. Pure Java (no Android imports) so
 * the exact code that runs on device is host-testable with javac —
 * see android/tools/BackupCryptoTest.java.
 *
 * <p>Envelope format (version 1), all integers big-endian:
 * <pre>
 *   magic       4 bytes  "RHBK"
 *   version     1 byte   1
 *   kdf         1 byte   1 = PBKDF2-HMAC-SHA256
 *   iterations  4 bytes  PBKDF2 iteration count
 *   saltLen     1 byte   16
 *   salt        saltLen bytes, random per backup
 *   ivLen       1 byte   12
 *   iv          ivLen bytes, random per backup
 *   ciphertext  rest     AES-256-GCM ciphertext + 128-bit tag
 * </pre>
 * The whole header (magic through iv) is the GCM additional
 * authenticated data, so tampering with the iteration count, salt
 * or iv fails authentication exactly like a wrong passphrase.
 *
 * <p>Choices and limits:
 * <ul>
 *   <li>{@value #ITERATIONS} PBKDF2 iterations (OWASP guidance for
 *       PBKDF2-HMAC-SHA256). On an old phone this takes a
 *       second or a few; callers run it off the UI thread. A
 *       decrypted header claiming fewer than
 *       {@value #MIN_ACCEPTED_ITERATIONS} or more than
 *       {@value #MAX_ACCEPTED_ITERATIONS} iterations is refused:
 *       the floor stops a downgrade attack on a stolen file, the
 *       ceiling stops a hostile file from hanging the import.</li>
 *   <li>PBKDF2 is implemented directly over HmacSHA256 with the
 *       passphrase encoded as UTF-8, instead of via
 *       SecretKeyFactory/PBEKeySpec, whose char-to-byte conversion
 *       differs between Android and desktop JVMs for non-ASCII
 *       passphrases. Same passphrase bytes derive the same key
 *       everywhere.</li>
 *   <li>Encryption refuses passphrases shorter than
 *       {@value #MIN_PASSPHRASE_CHARS} characters. Decryption
 *       accepts any non-empty passphrase, so a backup made under
 *       a future/older policy still opens.</li>
 *   <li>Wrong passphrase and corrupted/tampered ciphertext are
 *       indistinguishable (GCM tag failure) and reported as one
 *       error kind; no partial plaintext is ever returned.</li>
 *   <li>Passphrases arrive as char[] and derived key material is
 *       wiped after use; wiping the caller's char[] is the
 *       caller's job. Nothing here stores the passphrase.</li>
 * </ul>
 */
public final class BackupCrypto {
    private BackupCrypto() {}

    public static final int ITERATIONS = 600_000;
    public static final int MIN_ACCEPTED_ITERATIONS = 100_000;
    public static final int MAX_ACCEPTED_ITERATIONS = 5_000_000;
    public static final int MIN_PASSPHRASE_CHARS = 8;
    public static final int MAX_PASSPHRASE_CHARS = 1024;
    /** Sanity cap; the bridge enforces the tighter backup caps. */
    public static final int MAX_PLAINTEXT_BYTES = 32 * 1024 * 1024;

    private static final byte[] MAGIC = {'R', 'H', 'B', 'K'};
    private static final int VERSION = 1;
    private static final int KDF_PBKDF2_HMAC_SHA256 = 1;
    private static final int SALT_BYTES = 16;
    private static final int IV_BYTES = 12;
    private static final int KEY_BYTES = 32;
    private static final int TAG_BITS = 128;
    // magic(4) + version(1) + kdf(1) + iterations(4) + saltLen(1)
    private static final int FIXED_HEADER_BYTES = 11;

    /** Failure kinds the bridge maps to shell-facing error strings. */
    public static final class CryptoException extends Exception {
        public enum Kind {
            WRONG_PASSPHRASE_OR_CORRUPT,
            NOT_ENCRYPTED,
            UNSUPPORTED_VERSION,
            TOO_LARGE,
            WEAK_PASSPHRASE,
            EMPTY_PASSPHRASE,
            CRYPTO_UNAVAILABLE
        }
        public final Kind kind;
        CryptoException(Kind kind, String message) {
            super(message);
            this.kind = kind;
        }
    }

    /** True when {@code data} starts with the envelope magic. */
    public static boolean isEncrypted(byte[] data) {
        if (data == null || data.length < MAGIC.length) return false;
        for (int i = 0; i < MAGIC.length; i++) {
            if (data[i] != MAGIC[i]) return false;
        }
        return true;
    }

    /** Encrypt {@code plaintext} into a version-1 envelope. */
    public static byte[] encrypt(byte[] plaintext, char[] passphrase)
            throws CryptoException {
        if (plaintext == null || plaintext.length > MAX_PLAINTEXT_BYTES) {
            throw new CryptoException(CryptoException.Kind.TOO_LARGE,
                    "backup payload too large");
        }
        if (passphrase == null || passphrase.length == 0) {
            throw new CryptoException(CryptoException.Kind.EMPTY_PASSPHRASE,
                    "passphrase is empty");
        }
        if (passphrase.length < MIN_PASSPHRASE_CHARS) {
            throw new CryptoException(CryptoException.Kind.WEAK_PASSPHRASE,
                    "passphrase shorter than " + MIN_PASSPHRASE_CHARS + " characters");
        }
        if (passphrase.length > MAX_PASSPHRASE_CHARS) {
            throw new CryptoException(CryptoException.Kind.WEAK_PASSPHRASE,
                    "passphrase longer than " + MAX_PASSPHRASE_CHARS + " characters");
        }
        SecureRandom random = new SecureRandom();
        byte[] salt = new byte[SALT_BYTES];
        byte[] iv = new byte[IV_BYTES];
        random.nextBytes(salt);
        random.nextBytes(iv);

        // FIXED_HEADER_BYTES already includes the saltLen byte.
        byte[] header = new byte[FIXED_HEADER_BYTES + SALT_BYTES + 1 + IV_BYTES];
        int p = 0;
        System.arraycopy(MAGIC, 0, header, p, MAGIC.length);
        p += MAGIC.length;
        header[p++] = (byte) VERSION;
        header[p++] = (byte) KDF_PBKDF2_HMAC_SHA256;
        header[p++] = (byte) (ITERATIONS >>> 24);
        header[p++] = (byte) (ITERATIONS >>> 16);
        header[p++] = (byte) (ITERATIONS >>> 8);
        header[p++] = (byte) ITERATIONS;
        header[p++] = (byte) SALT_BYTES;
        System.arraycopy(salt, 0, header, p, SALT_BYTES);
        p += SALT_BYTES;
        header[p++] = (byte) IV_BYTES;
        System.arraycopy(iv, 0, header, p, IV_BYTES);

        byte[] key = deriveKey(passphrase, salt, ITERATIONS);
        try {
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(Cipher.ENCRYPT_MODE,
                    new SecretKeySpec(key, "AES"),
                    new GCMParameterSpec(TAG_BITS, iv));
            cipher.updateAAD(header);
            byte[] ciphertext = cipher.doFinal(plaintext);
            byte[] envelope = new byte[header.length + ciphertext.length];
            System.arraycopy(header, 0, envelope, 0, header.length);
            System.arraycopy(ciphertext, 0, envelope, header.length, ciphertext.length);
            return envelope;
        } catch (Exception e) {
            throw new CryptoException(CryptoException.Kind.CRYPTO_UNAVAILABLE,
                    "AES-GCM unavailable: " + e.getClass().getSimpleName());
        } finally {
            Arrays.fill(key, (byte) 0);
        }
    }

    /**
     * Decrypt a version-1 envelope. Any authentication failure is
     * {@link CryptoException.Kind#WRONG_PASSPHRASE_OR_CORRUPT} and
     * returns nothing — never partial plaintext.
     */
    public static byte[] decrypt(byte[] envelope, char[] passphrase)
            throws CryptoException {
        if (passphrase == null || passphrase.length == 0) {
            throw new CryptoException(CryptoException.Kind.EMPTY_PASSPHRASE,
                    "passphrase is empty");
        }
        if (passphrase.length > MAX_PASSPHRASE_CHARS) {
            throw new CryptoException(CryptoException.Kind.WRONG_PASSPHRASE_OR_CORRUPT,
                    "wrong passphrase or corrupted backup");
        }
        if (!isEncrypted(envelope) || envelope.length < FIXED_HEADER_BYTES) {
            throw new CryptoException(CryptoException.Kind.NOT_ENCRYPTED,
                    "not a rustyhome encrypted backup");
        }
        if (envelope.length > MAX_PLAINTEXT_BYTES + 4096) {
            throw new CryptoException(CryptoException.Kind.TOO_LARGE,
                    "backup payload too large");
        }
        int version = envelope[4] & 0xFF;
        int kdf = envelope[5] & 0xFF;
        if (version != VERSION || kdf != KDF_PBKDF2_HMAC_SHA256) {
            throw new CryptoException(CryptoException.Kind.UNSUPPORTED_VERSION,
                    "unsupported encrypted backup version " + version + "/" + kdf);
        }
        long iterations = ((long) (envelope[6] & 0xFF) << 24)
                | ((long) (envelope[7] & 0xFF) << 16)
                | ((long) (envelope[8] & 0xFF) << 8)
                | (envelope[9] & 0xFF);
        if (iterations < MIN_ACCEPTED_ITERATIONS
                || iterations > MAX_ACCEPTED_ITERATIONS) {
            // A header outside the accepted range is treated as
            // tampering, not as a version problem.
            throw new CryptoException(CryptoException.Kind.WRONG_PASSPHRASE_OR_CORRUPT,
                    "wrong passphrase or corrupted backup");
        }
        int saltLen = envelope[10] & 0xFF;
        int saltStart = FIXED_HEADER_BYTES;
        int ivLenPos = saltStart + saltLen;
        if (saltLen < 8 || saltLen > 64 || ivLenPos >= envelope.length) {
            throw corrupt();
        }
        int ivLen = envelope[ivLenPos] & 0xFF;
        int ivStart = ivLenPos + 1;
        int headerLen = ivStart + ivLen;
        // Ciphertext must hold at least the GCM tag.
        if (ivLen < 8 || ivLen > 16
                || envelope.length < headerLen + TAG_BITS / 8) {
            throw corrupt();
        }
        byte[] salt = Arrays.copyOfRange(envelope, saltStart, saltStart + saltLen);
        byte[] iv = Arrays.copyOfRange(envelope, ivStart, headerLen);
        byte[] header = Arrays.copyOfRange(envelope, 0, headerLen);

        byte[] key = deriveKey(passphrase, salt, (int) iterations);
        try {
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(Cipher.DECRYPT_MODE,
                    new SecretKeySpec(key, "AES"),
                    new GCMParameterSpec(TAG_BITS, iv));
            cipher.updateAAD(header);
            return cipher.doFinal(envelope, headerLen, envelope.length - headerLen);
        } catch (Exception e) {
            // AEADBadTagException (wrong passphrase / tampering) and
            // any provider failure collapse to the same clean error:
            // the caller must not learn which, and nothing partial
            // is returned either way.
            throw corrupt();
        } finally {
            Arrays.fill(key, (byte) 0);
        }
    }

    private static CryptoException corrupt() {
        return new CryptoException(
                CryptoException.Kind.WRONG_PASSPHRASE_OR_CORRUPT,
                "wrong passphrase or corrupted backup");
    }

    /**
     * PBKDF2-HMAC-SHA256, 32-byte output (one block, since the
     * HMAC-SHA256 output is already 32 bytes). Passphrase bytes
     * are UTF-8; the intermediate byte copy is wiped.
     */
    private static byte[] deriveKey(char[] passphrase, byte[] salt, int iterations)
            throws CryptoException {
        // Encode without materializing an un-wipeable String copy.
        java.nio.ByteBuffer encoded = StandardCharsets.UTF_8.encode(
                java.nio.CharBuffer.wrap(passphrase));
        byte[] password = new byte[encoded.remaining()];
        encoded.get(password);
        if (encoded.hasArray()) Arrays.fill(encoded.array(), (byte) 0);
        try {
            Mac mac = Mac.getInstance("HmacSHA256");
            mac.init(new SecretKeySpec(password, "HmacSHA256"));
            // U1 = PRF(password, salt || INT32_BE(1))
            mac.update(salt);
            byte[] u = mac.doFinal(new byte[]{0, 0, 0, 1});
            byte[] result = u.clone();
            for (int i = 1; i < iterations; i++) {
                u = mac.doFinal(u);
                for (int j = 0; j < result.length; j++) {
                    result[j] ^= u[j];
                }
            }
            Arrays.fill(u, (byte) 0);
            return result;
        } catch (Exception e) {
            throw new CryptoException(CryptoException.Kind.CRYPTO_UNAVAILABLE,
                    "HmacSHA256 unavailable: " + e.getClass().getSimpleName());
        } finally {
            Arrays.fill(password, (byte) 0);
        }
    }
}
