package org.miniremote

import android.app.Activity
import android.graphics.SurfaceTexture
import android.os.Bundle
import android.view.Surface
import android.view.TextureView
import java.util.concurrent.LinkedBlockingQueue

class LabActivity : Activity(), TextureView.SurfaceTextureListener {
    val surface = LinkedBlockingQueue<Surface>()
    @Volatile internal var video: Video? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(TextureView(this).apply { surfaceTextureListener = this@LabActivity })
    }
    override fun onSurfaceTextureAvailable(t: SurfaceTexture, width: Int, height: Int) {
        surface.offer(Surface(t))
    }
    override fun onSurfaceTextureUpdated(t: SurfaceTexture) {
        video?.presented(t.timestamp)
    }
    override fun onSurfaceTextureSizeChanged(t: SurfaceTexture, width: Int, height: Int) = Unit
    override fun onSurfaceTextureDestroyed(t: SurfaceTexture) = true
}
