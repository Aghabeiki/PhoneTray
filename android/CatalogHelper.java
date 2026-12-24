import android.content.Context;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.drawable.Drawable;
import android.os.Looper;
import android.os.UserHandle;
import android.util.Base64;

import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * One-shot app catalog helper, run via app_process on the device:
 *
 *   app_process -Djava.class.path=/path/catalog-helper.jar \
 *       /system/bin CatalogHelper <requested-user-id>
 *
 * Prints one record per launchable app (current user scope, enabled
 * MAIN + CATEGORY_LAUNCHER activities, deduplicated by package) in the
 * wire format defined below:
 *
 *   @@APP {"package":...,"label":...,"version_code":...,"last_update_time":...,"icon_png_b64":"..."}
 *   ...
 *   @@DONE {"count":N}
 * or, when the bounded enumeration cannot complete:
 *   @@INCOMPLETE {"reason":"time|bytes|apps|fatal","count":N}
 * A requested Android user id is required as argv[0]. The helper compares it
 * with ActivityManager.getCurrentUser() before creating the scoped context.
 *
 * Icons are rendered by the helper itself: the Drawable returned by
 * PackageManager.loadIcon is drawn onto a 96x96 ARGB bitmap (works for
 * bitmap, vector and adaptive icons without casts), encoded as PNG and
 * base64. A bad icon yields "icon_png_b64":"" and never loses the rest
 * of the catalog.
 *
 * Scope limits: no sockets, no service, no APK install, no screen
 * capture, no credentials, no security operations, no persistent phone
 * cache. Print and exit.
 */
public final class CatalogHelper {

    // --- Catalog protocol constants (must stay in sync) ---
    private static final String CATALOG_APP_PREFIX = "@@APP ";
    private static final String CATALOG_DONE_PREFIX = "@@DONE ";
    private static final String CATALOG_INCOMPLETE_PREFIX = "@@INCOMPLETE ";
    private static final String CATALOG_ERROR_PREFIX = "@@ERROR ";
    private static final int ICON_SIZE_PX = 96;
    private static final int MAX_RECORD_BYTES = 128 * 1024;
    /** Largest decoded icon PNG the Rust side accepts (MAX_ICON_PNG_BYTES). */
    static final int MAX_ICON_PNG_BYTES = 96 * 1024;
    private static final int MAX_LABEL_CHARS = 256;
    private static final int MAX_TOTAL_BYTES = 32 * 1024 * 1024;
    private static final int MAX_APPS = 2048;
    private static final long MAX_CATALOG_SECS = 30L;

    private CatalogHelper() {
    }

    public static void main(String[] args) {
        long startMs = System.currentTimeMillis();
        int count = 0;
        String incompleteReason = null;
        if (args == null || args.length != 1) {
            emitError("invalid_arguments", "requested user id is required");
            System.exit(2);
            return;
        }
        final int requestedUser;
        try {
            requestedUser = requestedUserFromArgs(args);
        } catch (IllegalArgumentException invalid) {
            emitError("invalid_requested_user", invalid.getMessage());
            System.exit(2);
            return;
        }
        try {
            Context ctx = getShellContext(requestedUser);
            PackageManager pm = ctx.getPackageManager();

            Intent intent = new Intent(Intent.ACTION_MAIN)
                    .addCategory(Intent.CATEGORY_LAUNCHER);
            List<ResolveInfo> infos = pm.queryIntentActivities(intent, 0);

            // Deduplicate by package, keeping first-seen order.
            LinkedHashMap<String, ResolveInfo> byPackage = new LinkedHashMap<>();
            if (infos != null) {
                for (ResolveInfo ri : infos) {
                    if (ri == null || ri.activityInfo == null) {
                        continue;
                    }
                    String pkg = ri.activityInfo.packageName;
                    if (pkg == null || pkg.isEmpty()) {
                        continue;
                    }
                    byPackage.putIfAbsent(pkg, ri);
                }
            }

            long totalBytes = 0;
            for (Map.Entry<String, ResolveInfo> entry : byPackage.entrySet()) {
                if (count >= MAX_APPS) {
                    incompleteReason = "apps";
                    break;
                }
                if (System.currentTimeMillis() - startMs > MAX_CATALOG_SECS * 1000L) {
                    incompleteReason = "time";
                    break;
                }

                String line;
                try {
                    line = buildRecord(entry.getValue(), pm, true);
                } catch (Throwable t) {
                    // Last-resort minimal record so one bad app cannot
                    // silently vanish from the catalog.
                    try {
                        JSONObject o = new JSONObject();
                        o.put("package", entry.getKey());
                        o.put("label", "");
                        o.put("version_code", 0L);
                        o.put("last_update_time", 0L);
                        o.put("icon_png_b64", "");
                        line = CATALOG_APP_PREFIX + o.toString();
                    } catch (Throwable ignored) {
                        continue;
                    }
                }

                int recordBytes = line.getBytes(StandardCharsets.UTF_8).length + 1; // + '\n'
                if (!recordFits(recordBytes)) {
                    // An oversized icon must not hide the app: retry without it.
                    try {
                        line = buildRecord(entry.getValue(), pm, false);
                        recordBytes = line.getBytes(StandardCharsets.UTF_8).length + 1;
                    } catch (Throwable t) {
                        recordBytes = MAX_RECORD_BYTES + 1;
                    }
                }
                if (!recordFits(recordBytes)) {
                    try {
                        JSONObject o = new JSONObject();
                        o.put("package", entry.getKey());
                        o.put("label", "");
                        o.put("version_code", 0L);
                        o.put("last_update_time", 0L);
                        o.put("icon_png_b64", "");
                        line = CATALOG_APP_PREFIX + o.toString();
                        recordBytes = line.getBytes(StandardCharsets.UTF_8).length + 1;
                    } catch (Throwable ignored) {
                        continue;
                    }
                    if (!recordFits(recordBytes)) {
                        continue; // protective bound: even the minimal record is oversized
                    }
                }
                if (totalBytes + recordBytes > MAX_TOTAL_BYTES) {
                    incompleteReason = "bytes";
                    break;
                }
                System.out.println(line);
                totalBytes += recordBytes;
                count++;
            }
        } catch (UserMismatch mismatch) {
            emitError("user_mismatch", mismatch.getMessage());
            System.exit(2);
        } catch (Throwable fatal) {
            incompleteReason = "fatal";
            System.err.println("CatalogHelper fatal: " + fatal);
        }

        try {
            System.out.println(terminalRecord(count, incompleteReason));
            if (incompleteReason == null) {
                System.out.flush();
                System.exit(0);
            }
        } catch (Throwable ignored) {
            // The process still exits non-zero; the desktop parser rejects EOF.
        }
        System.out.flush();
        System.exit(2);
    }

    static int requestedUserFromArgs(String[] args) {
        if (args == null || args.length != 1) {
            throw new IllegalArgumentException("requested user id is required");
        }
        return parseUserId(args[0]);
    }

    static int parseUserId(String value) {
        if (value == null || value.isEmpty() || value.startsWith("-")) {
            throw new IllegalArgumentException("requested user id must be a decimal integer");
        }
        try {
            long parsed = Long.parseLong(value);
            if (parsed < 0 || parsed > 100000L) {
                throw new IllegalArgumentException("requested user id is out of range");
            }
            return (int) parsed;
        } catch (NumberFormatException invalid) {
            throw new IllegalArgumentException("requested user id must be a decimal integer");
        }
    }

    static String errorRecord(String code, String message) {
        return CATALOG_ERROR_PREFIX + "{\"code\":\"" + jsonEscape(code)
                + "\",\"message\":\"" + jsonEscape(message == null ? "" : message)
                + "\"}";
    }

    static String terminalRecord(int count, String incompleteReason) {
        if (incompleteReason == null) {
            return CATALOG_DONE_PREFIX + "{\"count\":" + count + "}";
        }
        return CATALOG_INCOMPLETE_PREFIX + "{\"reason\":\""
                + jsonEscape(incompleteReason) + "\",\"count\":" + count + "}";
    }

    private static String jsonEscape(String value) {
        return value.replace("\\", "\\\\").replace("\"", "\\\"")
                .replace("\n", "\\n").replace("\r", "\\r");
    }

    private static void emitError(String code, String message) {
        System.out.println(errorRecord(code, message));
        System.out.flush();
    }

    /**
     * Obtain a shell-compatible Context for the current user.
     * ActivityThread/AppGlobals are hidden APIs (not in the SDK
     * android.jar used to compile), so they are reached via reflection.
     */
    private static Context getShellContext(int requestedUser) throws Exception {
        Context base = null;
        Throwable activityThreadFailure = null;
        Throwable appGlobalsFailure = null;

        // 1) ActivityThread.systemMain() + currentActivityThread().getSystemContext()
        try {
            if (Looper.myLooper() == null) {
                Looper.prepareMainLooper();
            }
            Class<?> atClass = Class.forName("android.app.ActivityThread");
            java.lang.reflect.Method systemMain = atClass.getDeclaredMethod("systemMain");
            systemMain.setAccessible(true);
            Object at = systemMain.invoke(null);
            if (at != null) {
                java.lang.reflect.Method getSystemContext =
                        atClass.getDeclaredMethod("getSystemContext");
                getSystemContext.setAccessible(true);
                Object ctx = getSystemContext.invoke(at);
                if (ctx instanceof Context) {
                    base = (Context) ctx;
                }
            }
        } catch (Throwable failure) {
            activityThreadFailure = failure;
        }

        // 2) AppGlobals.getInitialApplication()
        if (base == null) {
            try {
                Class<?> agClass = Class.forName("android.app.AppGlobals");
                java.lang.reflect.Method getInitialApplication =
                        agClass.getDeclaredMethod("getInitialApplication");
                getInitialApplication.setAccessible(true);
                Object app = getInitialApplication.invoke(null);
                if (app instanceof Context) {
                    base = (Context) app;
                }
            } catch (Throwable failure) {
                appGlobalsFailure = failure;
            }
        }
        if (base == null) {
            throw new IllegalStateException(
                    "no shell-compatible context available (ActivityThread: "
                            + failureSummary(activityThreadFailure)
                            + "; AppGlobals: "
                            + failureSummary(appGlobalsFailure)
                            + ")");
        }

        // A system context is normally user 0. Re-scope it to Android's current
        // foreground user so work/personal users cannot be mixed accidentally.
        Class<?> activityManager = Class.forName("android.app.ActivityManager");
        java.lang.reflect.Method currentUser = activityManager.getDeclaredMethod("getCurrentUser");
        currentUser.setAccessible(true);
        int userId = ((Integer) currentUser.invoke(null)).intValue();
        if (userId != requestedUser) {
            throw new UserMismatch("requested user " + requestedUser
                    + " does not match current user " + userId);
        }
        java.lang.reflect.Method userOf = UserHandle.class.getDeclaredMethod("of", int.class);
        userOf.setAccessible(true);
        Object user = userOf.invoke(null, userId);

        java.lang.reflect.Method asUser = Context.class.getDeclaredMethod(
                "createContextAsUser", UserHandle.class, int.class);
        asUser.setAccessible(true);
        Object scoped = asUser.invoke(base, user, 0);
        if (!(scoped instanceof Context)) {
            throw new IllegalStateException("could not create context for current user " + userId);
        }
        return (Context) scoped;
    }

    private static final class UserMismatch extends Exception {
        UserMismatch(String message) {
            super(message);
        }
    }

    private static String failureSummary(Throwable failure) {
        if (failure == null) {
            return "no context returned";
        }
        Throwable cause = failure.getCause() != null ? failure.getCause() : failure;
        return cause.getClass().getName() + ": " + String.valueOf(cause.getMessage());
    }

    /** Whether a record of this many bytes (newline included) may be emitted. */
    static boolean recordFits(int recordBytes) {
        return recordBytes <= MAX_RECORD_BYTES;
    }

    /** Whether a PNG of this many (decoded) bytes may be sent as an icon. */
    static boolean iconFits(int pngBytes) {
        return pngBytes <= MAX_ICON_PNG_BYTES;
    }

    /** Bound an untrusted label so it alone can never overflow a record. */
    static String boundLabel(String label) {
        if (label.length() <= MAX_LABEL_CHARS) {
            return label;
        }
        int end = MAX_LABEL_CHARS;
        if (Character.isHighSurrogate(label.charAt(end - 1))) {
            end--; // never split a surrogate pair
        }
        return label.substring(0, end);
    }

    private static String buildRecord(ResolveInfo ri, PackageManager pm, boolean withIcon)
            throws Exception {
        ActivityInfo ai = ri.activityInfo;
        String pkg = ai.packageName;

        String label;
        try {
            label = String.valueOf(ri.loadLabel(pm));
        } catch (Throwable t) {
            label = "";
        }
        label = boundLabel(label);

        long versionCode = 0L;
        long lastUpdateTime = 0L;
        try {
            PackageInfo pi = pm.getPackageInfo(pkg, 0);
            if (pi != null) {
                versionCode = pi.getLongVersionCode();
                lastUpdateTime = pi.lastUpdateTime;
            }
        } catch (Throwable ignored) {
            // keep defaults
        }

        String iconB64 = withIcon ? renderIcon(ri, pm) : "";

        int targetSdk = 0;
        boolean game = false;
        ApplicationInfo app = ai.applicationInfo;
        if (app != null) {
            targetSdk = app.targetSdkVersion;
            game = isGame(app.category, app.flags);
        }

        JSONObject o = new JSONObject();
        o.put("package", pkg);
        o.put("label", label);
        o.put("version_code", versionCode);
        o.put("last_update_time", lastUpdateTime);
        o.put("icon_png_b64", iconB64);
        o.put("orientation", orientationOf(ai.screenOrientation));
        o.put("target_sdk", targetSdk);
        o.put("is_game", game);
        return CATALOG_APP_PREFIX + o.toString();
    }

    /**
     * Orientation lock of a launcher activity: "portrait", "landscape" or
     * "any". Only explicit locks count; sensor/user/unspecified/behind and
     * anything unknown are "any", so an app is never hidden on a guess.
     */
    static String orientationOf(int screenOrientation) {
        switch (screenOrientation) {
            case ActivityInfo.SCREEN_ORIENTATION_PORTRAIT:
            case ActivityInfo.SCREEN_ORIENTATION_REVERSE_PORTRAIT:
            case ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT:
            case ActivityInfo.SCREEN_ORIENTATION_USER_PORTRAIT:
                return "portrait";
            case ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE:
            case ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE:
            case ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE:
            case ActivityInfo.SCREEN_ORIENTATION_USER_LANDSCAPE:
                return "landscape";
            default:
                return "any";
        }
    }

    /**
     * Whether an app declares itself a game (appCategory="game", or the older
     * isGame flag). Games are exempt from Android's large-screen override.
     */
    @SuppressWarnings("deprecation")
    static boolean isGame(int category, int flags) {
        return category == ApplicationInfo.CATEGORY_GAME
                || (flags & ApplicationInfo.FLAG_IS_GAME) != 0;
    }

    /**
     * Draw the launcher icon Drawable itself onto a 96x96 ARGB bitmap
     * and return the PNG as base64. Covers bitmap, vector and adaptive
     * icons without any casts. Any failure yields "".
     */
    private static String renderIcon(ResolveInfo ri, PackageManager pm) {
        Bitmap bmp = null;
        try {
            Drawable d = ri.loadIcon(pm);
            if (d == null) {
                return "";
            }
            bmp = Bitmap.createBitmap(ICON_SIZE_PX, ICON_SIZE_PX, Bitmap.Config.ARGB_8888);
            Canvas canvas = new Canvas(bmp);
            d.setBounds(0, 0, ICON_SIZE_PX, ICON_SIZE_PX);
            d.draw(canvas);
            ByteArrayOutputStream bos = new ByteArrayOutputStream();
            bmp.compress(Bitmap.CompressFormat.PNG, 100, bos);
            byte[] png = bos.toByteArray();
            if (!iconFits(png.length)) {
                return ""; // too large: generic icon, app still listed
            }
            return Base64.encodeToString(png, Base64.NO_WRAP);
        } catch (Throwable t) {
            return "";
        } finally {
            if (bmp != null) {
                bmp.recycle();
            }
        }
    }
}
