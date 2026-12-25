package org.miniremote

import java.io.File
import java.net.URL
import org.junit.Assert.*
import org.junit.Test
import kotlinx.coroutines.runBlocking

class UpdatesTest {
    @Test fun stableVersionsOnly() {
        assertEquals(32000,versionCodeFor("0.32.0"))
        assertEquals(1002003,versionCodeFor("1.2.3"))
        for (bad in listOf("0.01.0","0.3.0-dev","v1.2.3","1.2.1000","1.1000.1","0.0.0","2100.0.1","1.2.3/")) {
            assertNull(versionCodeFor(bad))
        }
    }
    @Test fun scheduleCanBeDisabledAndResetsOnUpgrade() {
        assertFalse(updateDue(0,0,0,1,32000))
        assertTrue(updateDue(7,1,31000,2,32000))
        assertFalse(updateDue(30,1,32000,86_400_001,32000))
        assertTrue(updateDue(1,1,32000,86_400_001,32000))
        assertTrue(updateDue(7,100,32000,99,32000))
    }
    @Test fun rejectRedirectsOutsideAssetHosts() {
        assertTrue(AndroidUpdates.validMirror(URL("https://release-assets.githubusercontent.com/file?a=b")))
        for (bad in listOf("http://release-assets.githubusercontent.com/a","https://objects.githubusercontent.com.evil.example/a",
              "https://user@objects.githubusercontent.com/a","https://objects.githubusercontent.com:444/a"))
            assertFalse(AndroidUpdates.validMirror(URL(bad)))
    }
    @Test fun exactDownloadOnly() = runBlocking {
        val asset=ApkAsset("0.32.0",32000,"",3,"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        val file=File.createTempFile("update-",".part")
        try {
            for(value in listOf("ab","abcd","abd")) {
                assertTrue(runCatching{AndroidUpdates.copyVerified(value.byteInputStream(),file,asset){}}.isFailure)
                assertFalse(file.exists())
            }
            AndroidUpdates.copyVerified("abc".byteInputStream(),file,asset){}
            assertEquals("abc",file.readText())
        } finally { file.delete() }
    }
}
