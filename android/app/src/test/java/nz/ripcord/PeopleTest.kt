package nz.ripcord

import com.google.zxing.BinaryBitmap
import com.google.zxing.RGBLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import org.junit.Assert.*
import org.junit.Test
import uniffi.ripcord.ChannelKind
import uniffi.ripcord.DirectSummary
import uniffi.ripcord.Member
import uniffi.ripcord.PresenceStatus

class PeopleTest {
    @Test fun filterAfterDistinguishingNamesAndExcludeBannedMembers() {
        fun member(id: Long, name: String, status: PresenceStatus, banned: Boolean = false) =
            Member(id, name, null, null, emptyList(), banned, status, 0, null, null)
        val directory = MemberDirectory(listOf(
            member(1, "Lee", PresenceStatus.UNKNOWN),
            member(2, "lee", PresenceStatus.ONLINE),
            member(3, "Sam", PresenceStatus.IDLE),
            member(4, "Ben", PresenceStatus.AWAY),
            member(5, "Cleo", PresenceStatus.ONLINE, banned = true),
        ))
        val sections = directory.all.byPresence("")
        assertEquals(listOf("Online", "Away", "Offline"), sections.keys.toList())
        assertEquals(listOf("lee #2", "Ben", "Sam", "Lee #1"), sections.values.flatten().map { it.name })
        assertEquals(1L, directory.all.byPresence(" LEE #1 ").values.single().single().id)
    }

    @Test fun startingFromAnotherChatRequiresNewPeopleAndCountsFixedMembersTowardsTheLimit() {
        fun including(vararg added: Long) = DirectRecipients(1, (1L..9L).toList(), added.toList(), "", emptyList())
        assertFalse(including().valid)
        assertFalse(including(2).valid)
        val last = including(10)
        assertTrue(last.full && last.valid)
        assertEquals((2L..10L).toSet(), last.selected)
        assertFalse(including(10, 11).valid)
        assertFalse(DirectRecipients(1, listOf(1), listOf(2), "", emptyList()).valid)
    }

    @Test fun onlyExactGroupsSuggestANewNameAndNameLimitsCountUnicodeScalars() {
        val existing = DirectSummary(-4, ChannelKind.GROUP_DIRECT, "Planning", listOf(1, 2, 3), null, 0)
        fun selection(ids: List<Long>, name: String = "") = DirectRecipients(1, null, ids, name, listOf(existing))
        val pair = selection(listOf(2), "x".repeat(65))
        assertTrue(pair.valid && !pair.group)
        assertFalse(selection(listOf(2, 4)).suggestName)
        val same = selection(listOf(3, 2), "  ")
        assertTrue(same.group && same.suggestName && same.valid)
        assertNull(same.groupName)
        val name = "😀".repeat(64)
        val named = selection(listOf(2, 3), " $name ")
        assertTrue(named.valid && !named.suggestName)
        assertEquals(name, named.groupName)
        assertFalse(selection(listOf(2, 3), name + "a").valid)
    }

    @Test fun authenticatorQrRoundTripsTheSetupUriAndNeverPromotesAWebLink() {
        val uri = "otpauth://totp/Ripcord%3Aalias?secret=JBSWY3DPEHPK3PXP&issuer=Ripcord"
        val matrix = requireNotNull(authenticatorQr(uri))
        val side = matrix.width * 4
        val pixels = IntArray(side * side) { if (matrix[it % side / 4, it / side / 4]) 0 else 0xffffff }
        val image = BinaryBitmap(HybridBinarizer(RGBLuminanceSource(side, side, pixels)))
        assertEquals(uri, QRCodeReader().decode(image).text)
        assertNull(authenticatorQr("https://example.org/?uri=$uri"))
    }
}
