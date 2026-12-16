package com.arman.firefoxvpn

import org.junit.Assert.assertEquals
import org.junit.Test

class NextBypassTest {
    private val region = setOf("ir.bank", "ir.taxi", "ir.shop")

    @Test
    fun aNewlyInstalledRegionAppIsBypassed() {
        val (after, declined) = nextBypass(
            before = setOf("ir.bank", "user.pick"),
            region = region,
            installed = setOf("ir.bank", "ir.taxi", "user.pick"),
            declined = emptySet(),
            migrating = false,
        )
        assertEquals(setOf("ir.bank", "ir.taxi", "user.pick"), after)
        assertEquals(emptySet<String>(), declined)
    }

    @Test
    fun aDeclinedAppStaysInTheVpn() {
        val (after, declined) = nextBypass(
            before = setOf("ir.bank"),
            region = region,
            installed = setOf("ir.bank", "ir.taxi"),
            declined = setOf("ir.taxi"),
            migrating = false,
        )
        assertEquals(setOf("ir.bank"), after)
        assertEquals(setOf("ir.taxi"), declined)
    }

    @Test
    fun aRemovedRegionAppLeavesTheList() {
        val (after, _) = nextBypass(
            before = setOf("ir.bank", "ir.shop", "user.pick"),
            region = region,
            installed = setOf("ir.bank", "user.pick"),
            declined = emptySet(),
            migrating = false,
        )
        assertEquals(setOf("ir.bank", "user.pick"), after)
    }

    @Test
    fun migratingKeepsWhatTheUserUncheckedBefore() {
        val (after, declined) = nextBypass(
            before = setOf("ir.bank"),
            region = region,
            installed = setOf("ir.bank", "ir.taxi"),
            declined = emptySet(),
            migrating = true,
        )
        assertEquals(setOf("ir.bank"), after)
        assertEquals(setOf("ir.taxi"), declined)
    }
}
