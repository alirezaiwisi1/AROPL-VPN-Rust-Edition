package com.arman.firefoxvpn

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NetworkConnectivityTest {
    @Test
    fun anInternetNetworkCountsWithoutValidationButNotASignInPage() {
        // Not validated (Google's check blocked) still counts: the core tries.
        assertTrue(hasPublicInternet(internet = true, captivePortal = false))
        assertFalse(hasPublicInternet(internet = true, captivePortal = true))
        assertFalse(hasPublicInternet(internet = false, captivePortal = false))
    }
}
