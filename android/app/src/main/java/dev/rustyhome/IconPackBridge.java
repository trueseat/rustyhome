package dev.rustyhome;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.content.res.Resources;
import android.content.res.XmlResourceParser;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PorterDuff;
import android.graphics.PorterDuffXfermode;
import android.graphics.RectF;
import android.graphics.drawable.AdaptiveIconDrawable;
import android.graphics.drawable.BitmapDrawable;
import android.graphics.drawable.Drawable;
import android.util.Base64;
import android.util.Xml;

import org.xmlpull.v1.XmlPullParser;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * Icon-pack support (ADW/Nova de facto standard), called from Rust via
 * JNI like {@link LauncherBridge}. Resources only: packs are opened with
 * {@code createPackageContext(pack, CONTEXT_IGNORE_SECURITY)} — never
 * {@code CONTEXT_INCLUDE_CODE}, never class loading, never executing pack
 * code. Only the pack's {@code appfilter}/{@code drawable} XML and its
 * drawables are read. Nothing here touches the network or needs a
 * permission.
 *
 * <p>Discovery needs the manifest {@code <queries>} intents for the three
 * theme actions below (package visibility, API 30+); without them
 * {@link #listPacks} sees only packs already visible to us.
 *
 * <p>Wire formats (labels/names sanitized of tab/newline):
 * <ul>
 *   <li>{@link #listPacks}: one pack per line, "package \t label",
 *       sorted by label.</li>
 *   <li>{@link #packDrawables}: one drawable name per line, sorted.</li>
 *   <li>{@link #iconPng}: base64 PNG, or "" when the pack has no icon
 *       for the component (caller falls back to the system icon).</li>
 *   <li>{@link #mappingCount}: decimal count as a string.</li>
 * </ul>
 *
 * <p>Choices and limits:
 * <ul>
 *   <li>All public methods return "" (or "0") on any failure and never
 *       throw, including for a null activity or unknown pack.</li>
 *   <li>Parsed packs are cached per package (at most
 *       {@value #MAX_CACHED_PACKS}, eldest evicted) and reloaded when the
 *       pack's versionCode changes (checked at most once a minute per
 *       pack, not per icon). Failed loads are not cached.</li>
 *   <li>Mapping entries are capped at {@value #MAX_MAPPING_ENTRIES};
 *       a later duplicate component wins over an earlier one.
 *       {@link #packDrawables} returns at most
 *       {@value #MAX_DRAWABLE_NAMES} names.</li>
 *   <li>{@code iconback}/{@code iconmask}/{@code iconupon}/{@code scale}
 *       (img1 only) are applied whenever the pack defines them, to
 *       mapped and override icons alike, so a hand-picked override keeps
 *       the pack's framing. Order: back, icon scaled by the scale
 *       factor, mask erased with DST_OUT (mask alpha is inverse: opaque
 *       mask pixels cut the icon away), upon on top. The result is then
 *       clipped to the requested shape like system icons.</li>
 *   <li>Component strings accept "pkg/class", "pkg/.Class",
 *       "ComponentInfo{pkg/class}", and the LauncherBridge app-key form
 *       "pkg/class@serial". A package-only appfilter entry matches any
 *       component of that package when no exact entry exists.</li>
 *   <li>Not supported: dynamic calendar icons, multiple iconbacks
 *       (img2+), themed/monochrome tinting of pack icons.</li>
 * </ul>
 */
public final class IconPackBridge {
    private IconPackBridge() {}

    private static final String[] THEME_ACTIONS = {
            "org.adw.launcher.THEMES",
            "com.gau.go.launcherex.theme",
            "org.adw.launcher.icons.ACTION_PICK_ICON",
    };

    private static final int MAX_MAPPING_ENTRIES = 20000;
    private static final int MAX_DRAWABLE_NAMES = 5000;
    private static final int MAX_NAME_SET = 25000;
    private static final int MAX_XML_EVENTS = 300000;
    private static final int MAX_CACHED_PACKS = 8;
    private static final long VERSION_CHECK_TTL_MS = 60 * 1000;
    private static final int MAX_DRAWABLE_ID_CACHE = 512;

    /** One parsed icon pack. Mapping immutable; caches below mutate. */
    private static final class Pack {
        final String pkg;
        final long versionCode;
        final Context context; // keeps the pack's assets/resources alive
        final Resources resources;
        /** Normalized component ("pkg/class" or "pkg") -> drawable name. */
        final Map<String, String> mapping;
        /** Mapping values union drawable.xml names, sorted. */
        final List<String> drawableNames;
        final String iconBack;  // drawable name or null
        final String iconMask;  // drawable name or null
        final String iconUpon;  // drawable name or null
        final float scale;      // icon scale factor, 1 = full size
        /** Last PackageManager version check (guarded by CACHE). */
        long lastVersionCheckMs;
        /** Drawable name -> resource id (0 = absent), bounded. */
        final Map<String, Integer> drawableIds = new HashMap<>();

        Pack(String pkg, long versionCode, Context context, Resources resources,
             Map<String, String> mapping, List<String> drawableNames,
             String iconBack, String iconMask, String iconUpon, float scale) {
            this.pkg = pkg;
            this.versionCode = versionCode;
            this.context = context;
            this.resources = resources;
            this.mapping = mapping;
            this.drawableNames = drawableNames;
            this.iconBack = iconBack;
            this.iconMask = iconMask;
            this.iconUpon = iconUpon;
            this.scale = scale;
        }
    }

    /** Parsed packs by package, access-ordered for eldest eviction. */
    private static final Map<String, Pack> CACHE =
            new LinkedHashMap<String, Pack>(16, 0.75f, true) {
                @Override
                protected boolean removeEldestEntry(Map.Entry<String, Pack> eldest) {
                    return size() > MAX_CACHED_PACKS;
                }
            };

    // ---- discovery ------------------------------------------------------

    /**
     * Installed icon packs, "package \t label" per line sorted by label
     * (then package). Discovered via the ADW/GO theme intent actions,
     * deduped by package; our own package is excluded. "" if none.
     */
    public static String listPacks(Activity activity) {
        try {
            if (activity == null) return "";
            PackageManager pm = activity.getPackageManager();
            String own = activity.getPackageName();
            Map<String, String> byPackage = new HashMap<>();
            for (String action : THEME_ACTIONS) {
                List<ResolveInfo> found;
                try {
                    found = pm.queryIntentActivities(new Intent(action), 0);
                } catch (Exception e) {
                    continue;
                }
                if (found == null) continue;
                for (ResolveInfo info : found) {
                    if (info == null || info.activityInfo == null) continue;
                    String pkg = info.activityInfo.packageName;
                    if (pkg == null || pkg.isEmpty() || pkg.equals(own)) continue;
                    String label = "";
                    try {
                        CharSequence loaded = info.loadLabel(pm);
                        if (loaded != null) label = sanitize(loaded.toString()).trim();
                    } catch (Exception e) {
                        // fall through to package name
                    }
                    if (label.isEmpty()) label = pkg;
                    String existing = byPackage.get(pkg);
                    // Keep the first real label; a package-name fallback
                    // may be upgraded by a later action's result.
                    if (existing == null || (existing.equals(pkg) && !label.equals(pkg))) {
                        byPackage.put(pkg, label);
                    }
                }
            }
            List<Map.Entry<String, String>> packs =
                    new ArrayList<>(byPackage.entrySet());
            Collections.sort(packs, new Comparator<Map.Entry<String, String>>() {
                @Override
                public int compare(Map.Entry<String, String> a,
                                   Map.Entry<String, String> b) {
                    int byLabel = String.CASE_INSENSITIVE_ORDER.compare(
                            a.getValue(), b.getValue());
                    return byLabel != 0 ? byLabel : a.getKey().compareTo(b.getKey());
                }
            });
            StringBuilder sb = new StringBuilder();
            for (Map.Entry<String, String> pack : packs) {
                sb.append(sanitize(pack.getKey())).append('\t')
                        .append(pack.getValue()).append('\n');
            }
            return sb.toString();
        } catch (Throwable t) {
            return "";
        }
    }

    // ---- pack loading ---------------------------------------------------

    /**
     * Drawable names the pack offers for manual override: appfilter
     * mapping values plus drawable.xml entries, deduped, sorted, one per
     * line, at most {@value #MAX_DRAWABLE_NAMES}. "" if pack unknown.
     */
    public static String packDrawables(Activity activity, String packPkg) {
        try {
            Pack pack = loadPack(activity, packPkg);
            if (pack == null) return "";
            StringBuilder sb = new StringBuilder();
            int count = 0;
            for (String name : pack.drawableNames) {
                if (count++ >= MAX_DRAWABLE_NAMES) break;
                sb.append(name).append('\n');
            }
            return sb.toString();
        } catch (Throwable t) {
            return "";
        }
    }

    /** Number of component mappings in the pack, as a string ("0" if none/unknown). */
    public static String mappingCount(Activity activity, String packPkg) {
        try {
            Pack pack = loadPack(activity, packPkg);
            return String.valueOf(pack == null ? 0 : pack.mapping.size());
        } catch (Throwable t) {
            return "0";
        }
    }

    /**
     * Load (or return the cached) pack, reloading if its versionCode
     * changed since it was cached. Null when the pack is not installed
     * or its resources cannot be opened. A pack without appfilter.xml
     * still loads, with an empty mapping, so drawable.xml/override icons
     * keep working.
     */
    private static Pack loadPack(Activity activity, String packPkg) {
        if (activity == null || packPkg == null) return null;
        String pkg = packPkg.trim();
        if (pkg.isEmpty()) return null;
        // Version-check at most once per TTL per pack: this ran a
        // PackageManager query on every icon render (one binder
        // call per app icon) to catch pack updates. An updated
        // pack is still picked up within the TTL, and a pack
        // whose resources vanished fails rendering and falls
        // back to the system icon in the meantime.
        long now = System.currentTimeMillis();
        synchronized (CACHE) {
            Pack cached = CACHE.get(pkg);
            if (cached != null
                    && now - cached.lastVersionCheckMs < VERSION_CHECK_TTL_MS) {
                return cached;
            }
        }
        long version = packageVersionCode(activity, pkg);
        if (version < 0) {
            synchronized (CACHE) {
                CACHE.remove(pkg);
            }
            return null;
        }
        synchronized (CACHE) {
            Pack cached = CACHE.get(pkg);
            if (cached != null && cached.versionCode == version) {
                cached.lastVersionCheckMs = now;
                return cached;
            }
            Pack loaded = parsePack(activity, pkg, version);
            if (loaded == null) {
                CACHE.remove(pkg);
                return null;
            }
            loaded.lastVersionCheckMs = now;
            CACHE.put(pkg, loaded);
            return loaded;
        }
    }

    /** Long versionCode, or -1 when the package is not installed/visible. */
    private static long packageVersionCode(Activity activity, String pkg) {
        try {
            PackageInfo info = activity.getPackageManager().getPackageInfo(pkg, 0);
            return android.os.Build.VERSION.SDK_INT >= 28
                    ? info.getLongVersionCode() : info.versionCode;
        } catch (Exception e) {
            return -1;
        }
    }

    /** Open pack resources and parse appfilter + drawable XML. Null on failure. */
    private static Pack parsePack(Activity activity, String pkg, long version) {
        Context packContext;
        try {
            // IGNORE_SECURITY grants resource access; without
            // INCLUDE_CODE no pack code is loaded or executed.
            packContext = activity.createPackageContext(
                    pkg, Context.CONTEXT_IGNORE_SECURITY);
        } catch (Exception e) {
            return null;
        }
        Resources res = packContext.getResources();
        if (res == null) return null;

        Map<String, String> mapping = new HashMap<>();
        Set<String> names = new LinkedHashSet<>();
        String[] backMaskUpon = new String[3]; // back, mask, upon
        float[] scale = {1f};
        parseAppFilter(packContext, res, pkg, mapping, backMaskUpon, scale);
        for (String drawable : mapping.values()) {
            if (names.size() >= MAX_NAME_SET) break;
            names.add(drawable);
        }
        parseDrawableXml(packContext, res, pkg, names);

        List<String> sortedNames = new ArrayList<>(names);
        Collections.sort(sortedNames, new Comparator<String>() {
            @Override
            public int compare(String a, String b) {
                int ci = String.CASE_INSENSITIVE_ORDER.compare(a, b);
                return ci != 0 ? ci : a.compareTo(b);
            }
        });
        return new Pack(pkg, version, packContext, res, mapping, sortedNames,
                backMaskUpon[0], backMaskUpon[1], backMaskUpon[2], scale[0]);
    }

    /**
     * Parse appfilter (res/xml first, assets/appfilter.xml fallback):
     * item component/drawable, iconback/iconmask/iconupon img1, scale
     * factor. Best effort: a missing or malformed file leaves whatever
     * was parsed before the failure.
     */
    private static void parseAppFilter(Context packContext, Resources res, String pkg,
                                       Map<String, String> mapping,
                                       String[] backMaskUpon, float[] scale) {
        XmlPullParser parser = null;
        InputStream stream = null;
        try {
            int id = res.getIdentifier("appfilter", "xml", pkg);
            if (id != 0) {
                parser = res.getXml(id);
            } else {
                stream = packContext.getAssets().open("appfilter.xml");
                parser = Xml.newPullParser();
                parser.setInput(stream, null);
            }
            int events = 0;
            int event = parser.getEventType();
            while (event != XmlPullParser.END_DOCUMENT) {
                if (++events > MAX_XML_EVENTS) break;
                if (event == XmlPullParser.START_TAG) {
                    String tag = parser.getName();
                    if ("item".equals(tag)) {
                        String component = normalizeComponent(
                                parser.getAttributeValue(null, "component"));
                        String drawable = cleanDrawableName(
                                parser.getAttributeValue(null, "drawable"));
                        if (!component.isEmpty() && drawable != null
                                && (mapping.size() < MAX_MAPPING_ENTRIES
                                    || mapping.containsKey(component))) {
                            mapping.put(component, drawable); // later wins
                        }
                    } else if ("iconback".equals(tag)) {
                        backMaskUpon[0] = firstImageName(parser);
                    } else if ("iconmask".equals(tag)) {
                        backMaskUpon[1] = firstImageName(parser);
                    } else if ("iconupon".equals(tag)) {
                        backMaskUpon[2] = firstImageName(parser);
                    } else if ("scale".equals(tag)) {
                        String factor = parser.getAttributeValue(null, "factor");
                        if (factor != null) {
                            try {
                                float parsed = Float.parseFloat(factor.trim());
                                if (!Float.isNaN(parsed) && !Float.isInfinite(parsed)) {
                                    scale[0] = Math.max(0.1f, Math.min(2f, parsed));
                                }
                            } catch (NumberFormatException e) {
                                // keep previous/default scale
                            }
                        }
                    }
                }
                event = parser.next();
            }
        } catch (Exception e) {
            // Missing/malformed appfilter: keep what was parsed.
        } finally {
            closeQuietly(parser);
            closeQuietly(stream);
        }
    }

    /**
     * Parse drawable.xml (res/xml first, assets/drawable.xml fallback)
     * into {@code names}: item drawable (or name) attributes; category
     * titles are ignored. Best effort like {@link #parseAppFilter}.
     */
    private static void parseDrawableXml(Context packContext, Resources res, String pkg,
                                         Set<String> names) {
        XmlPullParser parser = null;
        InputStream stream = null;
        try {
            int id = res.getIdentifier("drawable", "xml", pkg);
            if (id != 0) {
                parser = res.getXml(id);
            } else {
                stream = packContext.getAssets().open("drawable.xml");
                parser = Xml.newPullParser();
                parser.setInput(stream, null);
            }
            int events = 0;
            int event = parser.getEventType();
            while (event != XmlPullParser.END_DOCUMENT) {
                if (++events > MAX_XML_EVENTS) break;
                if (event == XmlPullParser.START_TAG && "item".equals(parser.getName())) {
                    String name = cleanDrawableName(
                            parser.getAttributeValue(null, "drawable"));
                    if (name == null) {
                        name = cleanDrawableName(parser.getAttributeValue(null, "name"));
                    }
                    if (name != null && names.size() < MAX_NAME_SET) names.add(name);
                }
                event = parser.next();
            }
        } catch (Exception e) {
            // Missing/malformed drawable.xml: mapping values still listed.
        } finally {
            closeQuietly(parser);
            closeQuietly(stream);
        }
    }

    /** img1 attribute of iconback/iconmask/iconupon (drawable/img tolerated). */
    private static String firstImageName(XmlPullParser parser) {
        String name = cleanDrawableName(parser.getAttributeValue(null, "img1"));
        if (name == null) name = cleanDrawableName(parser.getAttributeValue(null, "drawable"));
        if (name == null) name = cleanDrawableName(parser.getAttributeValue(null, "img"));
        return name;
    }

    private static void closeQuietly(XmlPullParser parser) {
        if (parser instanceof XmlResourceParser) {
            try {
                ((XmlResourceParser) parser).close();
            } catch (Exception e) {
                // nothing to recover
            }
        }
    }

    private static void closeQuietly(InputStream stream) {
        if (stream != null) {
            try {
                stream.close();
            } catch (Exception e) {
                // nothing to recover
            }
        }
    }

    // ---- name / component normalization ---------------------------------

    private static String sanitize(String s) {
        if (s == null) return "";
        return s.replace('\t', ' ').replace('\n', ' ').replace('\r', ' ');
    }

    /**
     * Normalize a component reference to "pkg/class" (class fully
     * qualified) or bare "pkg". Accepts "ComponentInfo{pkg/class}",
     * "pkg/.Class", and a trailing "@serial" (LauncherBridge app key).
     * "" for null/blank/oversized input.
     */
    private static String normalizeComponent(String raw) {
        if (raw == null) return "";
        String s = raw.trim();
        if (s.isEmpty() || s.length() > 512) return "";
        if (s.startsWith("ComponentInfo{") && s.endsWith("}")) {
            s = s.substring("ComponentInfo{".length(), s.length() - 1).trim();
        }
        int at = s.indexOf('@');
        if (at >= 0) s = s.substring(0, at);
        int slash = s.indexOf('/');
        if (slash < 0) return s; // package-only entry
        String pkg = s.substring(0, slash).trim();
        String cls = s.substring(slash + 1).trim();
        if (pkg.isEmpty() || cls.isEmpty()) return "";
        if (cls.startsWith(".")) cls = pkg + cls;
        return pkg + "/" + cls;
    }

    /**
     * Normalize a drawable reference to a bare resource name, or null if
     * unusable. Strips "@drawable/" and a known image extension; only
     * resource-name characters [A-Za-z0-9_.-] are accepted, which also
     * keeps names safe for the tab/newline wire formats.
     */
    private static String cleanDrawableName(String raw) {
        if (raw == null) return null;
        String s = raw.trim();
        if (s.startsWith("@drawable/")) s = s.substring("@drawable/".length());
        String lower = s.toLowerCase(java.util.Locale.ROOT);
        for (String ext : new String[] {".png", ".webp", ".jpg", ".jpeg", ".xml"}) {
            if (lower.endsWith(ext)) {
                s = s.substring(0, s.length() - ext.length());
                break;
            }
        }
        if (s.isEmpty() || s.length() > 256) return null;
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            boolean ok = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z')
                    || (c >= '0' && c <= '9') || c == '_' || c == '.' || c == '-';
            if (!ok) return null;
        }
        return s;
    }

    // ---- icon rendering -------------------------------------------------
    // shapePath/densityFor duplicated from LauncherBridge (private there);
    // keep the two in sync so pack and system icons share shapes.

    /** Density (dpi) to request so a nominal 48dp icon covers sizePx. */
    private static int densityFor(int sizePx) {
        return Math.max(160, Math.min(640, sizePx * 10 / 3));
    }

    private static Path shapePath(String shape, int size) {
        Path path = new Path();
        float s = size;
        if ("square".equals(shape)) {
            path.addRect(0, 0, s, s, Path.Direction.CW);
        } else if ("rounded_square".equals(shape)) {
            float r = s * 0.25f;
            path.addRoundRect(new RectF(0, 0, s, s), r, r, Path.Direction.CW);
        } else if ("teardrop".equals(shape)) {
            float r = s * 0.5f;
            float small = s * 0.12f;
            // radii order: TL, TR, BR, BL (x,y pairs); BR is the point.
            float[] radii = {r, r, r, r, small, small, r, r};
            path.addRoundRect(new RectF(0, 0, s, s), radii, Path.Direction.CW);
        } else if ("squircle".equals(shape)) {
            // Superellipse |x|^4 + |y|^4 = 1 sampled as a polygon;
            // at icon sizes 72 segments are indistinguishable from curves.
            float c = s / 2f;
            int segments = 72;
            for (int i = 0; i <= segments; i++) {
                double t = 2.0 * Math.PI * i / segments;
                double cos = Math.cos(t);
                double sin = Math.sin(t);
                float x = c + c * (float) (Math.signum(cos) * Math.pow(Math.abs(cos), 0.5));
                float y = c + c * (float) (Math.signum(sin) * Math.pow(Math.abs(sin), 0.5));
                if (i == 0) path.moveTo(x, y); else path.lineTo(x, y);
            }
            path.close();
        } else { // "circle" and anything unknown
            path.addCircle(s / 2f, s / 2f, s / 2f, Path.Direction.CW);
        }
        return path;
    }

    /**
     * Load a pack drawable by name at a density covering sizePx;
     * null if absent. Resource ids are cached per pack
     * (getIdentifier is a string-table walk per call, and this
     * runs up to four times per icon). A raster drawable far
     * larger than the render size — packs shipping 512px PNGs in
     * drawable-nodpi — is downscaled once here so the draw does
     * not walk the full bitmap; the shared resource bitmap
     * itself is never recycled.
     */
    private static Drawable loadDrawable(Pack pack, String name, int sizePx) {
        if (name == null) return null;
        try {
            int id;
            synchronized (pack.drawableIds) {
                Integer cached = pack.drawableIds.get(name);
                if (cached != null) {
                    id = cached;
                } else {
                    id = pack.resources.getIdentifier(name, "drawable", pack.pkg);
                    if (pack.drawableIds.size() >= MAX_DRAWABLE_ID_CACHE) {
                        pack.drawableIds.clear();
                    }
                    pack.drawableIds.put(name, id);
                }
            }
            if (id == 0) return null;
            Drawable drawable;
            try {
                drawable = pack.resources.getDrawableForDensity(
                        id, densityFor(sizePx), null);
            } catch (Exception e) {
                drawable = pack.resources.getDrawable(id, null);
            }
            if (drawable instanceof BitmapDrawable) {
                Bitmap bitmap = ((BitmapDrawable) drawable).getBitmap();
                int cap = Math.max(LauncherBridge.MAX_ICON_PX, sizePx * 2);
                if (bitmap != null && (bitmap.getWidth() > cap
                        || bitmap.getHeight() > cap)) {
                    float scale = Math.min((float) cap / bitmap.getWidth(),
                            (float) cap / bitmap.getHeight());
                    Bitmap scaled = Bitmap.createScaledBitmap(bitmap,
                            Math.max(1, Math.round(bitmap.getWidth() * scale)),
                            Math.max(1, Math.round(bitmap.getHeight() * scale)),
                            true);
                    return new BitmapDrawable(pack.resources, scaled);
                }
            }
            return drawable;
        } catch (Exception e) {
            return null;
        }
    }

    /**
     * Draw a drawable into the given bounds. Adaptive icons are expanded
     * by 1.5x (108dp viewport, center 72dp visible) like LauncherBridge's
     * drawLayer, generalized from a square to a rect.
     */
    private static void drawDrawable(Drawable drawable, Canvas canvas,
                                     int left, int top, int right, int bottom) {
        if (drawable == null) return;
        if (drawable instanceof AdaptiveIconDrawable) {
            AdaptiveIconDrawable adaptive = (AdaptiveIconDrawable) drawable;
            int insetX = Math.round((right - left) * 0.25f);
            int insetY = Math.round((bottom - top) * 0.25f);
            drawPlain(adaptive.getBackground(), canvas,
                    left - insetX, top - insetY, right + insetX, bottom + insetY);
            drawPlain(adaptive.getForeground(), canvas,
                    left - insetX, top - insetY, right + insetX, bottom + insetY);
        } else {
            drawPlain(drawable, canvas, left, top, right, bottom);
        }
    }

    private static void drawPlain(Drawable drawable, Canvas canvas,
                                  int left, int top, int right, int bottom) {
        if (drawable == null) return;
        Drawable d = drawable.mutate();
        d.setBounds(left, top, right, bottom);
        d.draw(canvas);
    }

    /**
     * Render the pack icon for a component as base64 PNG.
     *
     * <p>Drawable resolution: {@code overrideDrawable} when non-empty,
     * else the appfilter mapping for {@code component} (exact, then
     * package-only). Returns "" when neither yields a drawable in the
     * pack — the caller falls back to the system icon. Never throws.
     *
     * <p>{@code shape} is one of circle/rounded_square/squircle/square/
     * teardrop (unknown = circle), same as LauncherBridge, applied as
     * an anti-aliased alpha mask. sizePx is clamped to
     * 1..LauncherBridge.MAX_ICON_PX (256). iconback/mask/upon/scale
     * apply whenever the
     * pack defines them; see class doc.
     */
    public static String iconPng(Activity activity, String packPkg, String component,
                                 String overrideDrawable, int sizePx, String shape) {
        Bitmap bitmap = null;
        Bitmap maskBitmap = null;
        try {
            Pack pack = loadPack(activity, packPkg);
            if (pack == null) return "";
            String name = cleanDrawableName(overrideDrawable);
            if (name == null) {
                String key = normalizeComponent(component);
                if (key.isEmpty()) return "";
                name = pack.mapping.get(key);
                if (name == null) {
                    int slash = key.indexOf('/');
                    if (slash > 0) name = pack.mapping.get(key.substring(0, slash));
                }
                if (name == null) return "";
            }
            int size = LauncherBridge.clampIconPx(sizePx);
            Drawable icon = loadDrawable(pack, name, size);
            if (icon == null) return "";
            Drawable back = loadDrawable(pack, pack.iconBack, size);
            Drawable mask = loadDrawable(pack, pack.iconMask, size);
            Drawable upon = loadDrawable(pack, pack.iconUpon, size);
            boolean framed = back != null || mask != null || upon != null;

            bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
            Canvas canvas = new Canvas(bitmap);
            if (framed) {
                drawDrawable(back, canvas, 0, 0, size, size);
                int inset = Math.round(size * (1f - pack.scale) / 2f);
                drawDrawable(icon, canvas, inset, inset, size - inset, size - inset);
                if (mask != null) {
                    // Erase where the mask is opaque (inverse alpha).
                    // Rendered offscreen because a generic Drawable has
                    // no paint to carry the xfermode.
                    maskBitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
                    drawDrawable(mask, new Canvas(maskBitmap), 0, 0, size, size);
                    Paint erase = new Paint(Paint.ANTI_ALIAS_FLAG);
                    erase.setXfermode(new PorterDuffXfermode(PorterDuff.Mode.DST_OUT));
                    canvas.drawBitmap(maskBitmap, 0, 0, erase);
                }
                drawDrawable(upon, canvas, 0, 0, size, size);
            } else {
                drawDrawable(icon, canvas, 0, 0, size, size);
            }
            // Anti-aliased shape mask (clipPath is aliased and
            // jagged at icon sizes; same fix as LauncherBridge).
            if (!"square".equals(shape)) {
                Paint shapeMask = new Paint(Paint.ANTI_ALIAS_FLAG);
                shapeMask.setXfermode(
                        new PorterDuffXfermode(PorterDuff.Mode.DST_IN));
                canvas.drawPath(shapePath(shape, size), shapeMask);
            }

            ByteArrayOutputStream out = new ByteArrayOutputStream();
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, out);
            return Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP);
        } catch (Throwable t) {
            return "";
        } finally {
            if (maskBitmap != null) maskBitmap.recycle();
            if (bitmap != null) bitmap.recycle();
        }
    }
}
