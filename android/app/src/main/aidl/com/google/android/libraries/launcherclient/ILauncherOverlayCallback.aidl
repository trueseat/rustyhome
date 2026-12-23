package com.google.android.libraries.launcherclient;

/*
 * Provider -> launcher callbacks. Order is the wire protocol;
 * never reorder.
 *
 * overlayScrollChanged: panel progress, 0 = closed, 1 = open.
 *   The launcher derives open/closed from these endpoints.
 * overlayStatusChanged: canonical bit 0 = overlay
 *   attached/present, NOT panel open. (rustyfeed historically
 *   sent 1 = fully open / 0 = fully closed transitions; the
 *   launcher must not treat status 1 as open either way, or
 *   an attach report poisons the first swipe.)
 */
interface ILauncherOverlayCallback {
    oneway void overlayScrollChanged(float progress);
    oneway void overlayStatusChanged(int status);
}
