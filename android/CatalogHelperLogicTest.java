/** Executable Android-independent checks for CatalogHelper's wire decisions. */
public final class CatalogHelperLogicTest {
    private static void expectThrows(String value) {
        try {
            CatalogHelper.requestedUserFromArgs(new String[] {value});
            throw new AssertionError("accepted invalid user: " + value);
        } catch (IllegalArgumentException expected) {
            // expected
        }
    }

    public static void main(String[] args) {
        try {
            CatalogHelper.requestedUserFromArgs(new String[0]);
            throw new AssertionError("accepted missing user");
        } catch (IllegalArgumentException expected) {
            if (!expected.getMessage().contains("required")) throw expected;
        }
        expectThrows("not-a-number");
        expectThrows("-1");
        expectThrows("100001");

        String mismatch = CatalogHelper.errorRecord("user_mismatch",
                "requested user 10 does not match current user 0");
        if (!mismatch.equals("@@ERROR {\"code\":\"user_mismatch\",\"message\":\"requested user 10 does not match current user 0\"}")) {
            throw new AssertionError(mismatch);
        }
        if (!CatalogHelper.terminalRecord(3, null).equals("@@DONE {\"count\":3}")) {
            throw new AssertionError("success record mismatch");
        }
        for (String reason : new String[] {"apps", "time", "bytes"}) {
            String record = CatalogHelper.terminalRecord(3, reason);
            if (!record.equals("@@INCOMPLETE {\"reason\":\"" + reason + "\",\"count\":3}")) {
                throw new AssertionError(record);
            }
        }
        if (!CatalogHelper.iconFits(96 * 1024) || CatalogHelper.iconFits(96 * 1024 + 1)) {
            throw new AssertionError("icon bound");
        }
        if (!CatalogHelper.recordFits(128 * 1024) || CatalogHelper.recordFits(128 * 1024 + 1)) {
            throw new AssertionError("record bound");
        }
        if (CatalogHelper.boundLabel("x".repeat(1000)).length() != 256
                || !CatalogHelper.boundLabel("ok").equals("ok")) {
            throw new AssertionError("label bound");
        }
        if (CatalogHelper.boundLabel("x".repeat(255) + "\uD83D\uDE00").length() != 255) {
            throw new AssertionError("label split a surrogate pair");
        }
        expectOrientation(android.content.pm.ActivityInfo.SCREEN_ORIENTATION_PORTRAIT, "portrait");
        expectOrientation(android.content.pm.ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT, "portrait");
        expectOrientation(android.content.pm.ActivityInfo.SCREEN_ORIENTATION_USER_PORTRAIT, "portrait");
        expectOrientation(android.content.pm.ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE, "landscape");
        expectOrientation(android.content.pm.ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE, "landscape");
        expectOrientation(android.content.pm.ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE, "landscape");
        expectOrientation(android.content.pm.ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED, "any");
        expectOrientation(android.content.pm.ActivityInfo.SCREEN_ORIENTATION_SENSOR, "any");
        expectOrientation(android.content.pm.ActivityInfo.SCREEN_ORIENTATION_FULL_USER, "any");
        expectOrientation(12345, "any");

        if (!CatalogHelper.isGame(android.content.pm.ApplicationInfo.CATEGORY_GAME, 0)) {
            throw new AssertionError("CATEGORY_GAME must be a game");
        }
        @SuppressWarnings("deprecation")
        int gameFlag = android.content.pm.ApplicationInfo.FLAG_IS_GAME;
        if (!CatalogHelper.isGame(android.content.pm.ApplicationInfo.CATEGORY_UNDEFINED, gameFlag)) {
            throw new AssertionError("FLAG_IS_GAME must be a game");
        }
        if (CatalogHelper.isGame(android.content.pm.ApplicationInfo.CATEGORY_PRODUCTIVITY, 0)) {
            throw new AssertionError("a productivity app is not a game");
        }
        System.out.println("CatalogHelperLogicTest OK");
    }

    private static void expectOrientation(int value, String expected) {
        String got = CatalogHelper.orientationOf(value);
        if (!got.equals(expected)) {
            throw new AssertionError("orientation " + value + ": expected " + expected + ", got " + got);
        }
    }
}
