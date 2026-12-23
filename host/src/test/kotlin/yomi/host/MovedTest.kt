package yomi.host

import eu.kanade.tachiyomi.source.model.SManga
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class MovedTest {
    private fun manga(address: String, id: String? = null) = SManga.create().apply {
        url = address
        id?.let { memo = JsonObject(mapOf("id" to JsonPrimitive(it))) }
    }

    @Test
    fun onlyANewAddressFromASourceWithoutIdsCounts() {
        assertEquals("/1-new", movedTo(manga("/1-old"), manga("/1-new")))
        assertNull(movedTo(manga("/1-old"), manga("/1-old")))
        assertNull(movedTo(manga("/1-old"), manga("")))
        assertNull(movedTo(manga("/1-old"), SManga.create()))
        assertNull(movedTo(manga("/futari-bus"), manga("/futari", "wrong")))
        // Older extension versions left ids behind
        assertEquals("/1-new", movedTo(manga("/1-old", "1"), manga("/1-new")))
    }
}
