package dev.rustyhome.benchmark

import android.content.Intent
import androidx.benchmark.macro.CompilationMode
import androidx.benchmark.macro.FrameTimingMetric
import androidx.benchmark.macro.MemoryUsageMetric
import androidx.benchmark.macro.StartupMode
import androidx.benchmark.macro.StartupTimingMetric
import androidx.benchmark.macro.junit4.MacrobenchmarkRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Tier B journeys for docs/PERFORMANCE.md budgets B1/B2/B3/B7/B8.
 *
 * Reference only — this module is not wired into settings.gradle.kts
 * yet (see ../README.md). Target must be the non-debuggable,
 * profileable `benchmark` build type of :app; Macrobenchmark refuses
 * debuggable targets.
 *
 * GPUI canvas caveats (PERFORMANCE.md §2): UiAutomator cannot find
 * drawer cells/search field by text or id, so journeys use coordinate
 * taps/swipes with the same ratios as scripts/perf/frame-stats.sh —
 * re-check them if the header layout changes. FrameTimingMetric may
 * capture no frames for a wgpu surface; verify on the reference
 * device at wiring time and record the answer in PERFORMANCE.md.
 */
@RunWith(AndroidJUnit4::class)
class RustyhomeBenchmark {

    @get:Rule
    val benchmarkRule = MacrobenchmarkRule()

    private fun homeIntent(): Intent =
        Intent(Intent.ACTION_MAIN).apply {
            setClassName(TARGET_PACKAGE, "$TARGET_PACKAGE.MainActivity")
            addCategory(Intent.CATEGORY_HOME)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }

    /** B1: cached cold start, budget <=500 ms (skeleton <=300 ms N/A). */
    @Test
    fun coldStartup() = benchmarkRule.measureRepeated(
        packageName = TARGET_PACKAGE,
        metrics = listOf(StartupTimingMetric(), MemoryUsageMetric()),
        compilationMode = CompilationMode.Partial(),
        startupMode = StartupMode.COLD,
        iterations = 10,
    ) {
        startActivityAndWait(homeIntent())
        // TTID is reported automatically; TTFD needs reportFullyDrawn()
        // in the app after first home frame (PERFORMANCE.md §8).
        device.wait(Until.hasObject(By.pkg(TARGET_PACKAGE)), 5_000)
    }

    /** B2 warm: process alive, activity recreated. */
    @Test
    fun warmStartup() = benchmarkRule.measureRepeated(
        packageName = TARGET_PACKAGE,
        metrics = listOf(StartupTimingMetric()),
        compilationMode = CompilationMode.Partial(),
        startupMode = StartupMode.WARM,
        iterations = 10,
    ) {
        startActivityAndWait(homeIntent())
    }

    /** B2 hot: true Home-press analogue; verdict journey for <=50 ms. */
    @Test
    fun hotStartup() = benchmarkRule.measureRepeated(
        packageName = TARGET_PACKAGE,
        metrics = listOf(StartupTimingMetric()),
        compilationMode = CompilationMode.Partial(),
        startupMode = StartupMode.HOT,
        iterations = 10,
    ) {
        startActivityAndWait(homeIntent())
    }

    /** B3/B8: drawer scroll frame timing + memory, warmed icons. */
    @Test
    fun drawerScroll() = benchmarkRule.measureRepeated(
        packageName = TARGET_PACKAGE,
        metrics = listOf(FrameTimingMetric(), MemoryUsageMetric()),
        compilationMode = CompilationMode.Partial(),
        startupMode = StartupMode.WARM,
        iterations = 5,
        setupBlock = {
            startActivityAndWait(homeIntent())
            openDrawer()
            flingDrawer(times = 4) // warm icon cache; not measured
        },
    ) {
        flingDrawer(times = 10)
    }

    /** B7 (proposed): per-keystroke filter+render, diacritics query. */
    @Test
    fun searchTyping() = benchmarkRule.measureRepeated(
        packageName = TARGET_PACKAGE,
        metrics = listOf(FrameTimingMetric()),
        compilationMode = CompilationMode.Partial(),
        startupMode = StartupMode.WARM,
        iterations = 5,
        setupBlock = {
            startActivityAndWait(homeIntent())
            openSearch()
        },
    ) {
        // Key events, not IME composition: measures filter+render,
        // not Gboard/Samsung keyboard quality (manual check).
        for (ch in "zrodlo") {
            device.pressKeyCode(keyCodeFor(ch))
            device.waitForIdle(200)
        }
        repeat(6) { device.pressKeyCode(android.view.KeyEvent.KEYCODE_DEL) } // clear query
    }

    // --- coordinate helpers (ratios mirror scripts/perf/frame-stats.sh) ---

    private val uiDevice: UiDevice
        get() = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())

    private fun openDrawer() {
        val w = uiDevice.displayWidth
        val h = uiDevice.displayHeight
        uiDevice.click(w * 78 / 100, h * 6 / 100) // "Apps" chip
        uiDevice.waitForIdle(1_000)
    }

    private fun openSearch() {
        val w = uiDevice.displayWidth
        val h = uiDevice.displayHeight
        uiDevice.click(w * 62 / 100, h * 6 / 100) // "Search" chip
        uiDevice.waitForIdle(1_000)
    }

    private fun flingDrawer(times: Int) {
        val device = uiDevice
        val cx = device.displayWidth / 2
        val yTop = device.displayHeight * 25 / 100
        val yBot = device.displayHeight * 80 / 100
        repeat(times) { i ->
            if (i % 2 == 0) {
                device.swipe(cx, yBot, cx, yTop, 12)
            } else {
                device.swipe(cx, yTop, cx, yBot, 12)
            }
            device.waitForIdle(600)
        }
    }

    private fun keyCodeFor(ch: Char): Int =
        android.view.KeyEvent.keyCodeFromString("KEYCODE_${ch.uppercaseChar()}")

    private companion object {
        const val TARGET_PACKAGE = "dev.rustyhome"
    }
}
