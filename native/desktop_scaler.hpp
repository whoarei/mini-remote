#pragma once
#include <d3dcompiler.h>

// The video processor converts NV12 at the source resolution. Only this pass
// resizes the resulting RGB image, to the exact physical client rectangle.
namespace desktop {
using Microsoft::WRL::ComPtr;

inline constexpr char shader[] = R"hlsl(
struct Vertex {
    float4 pos : SV_POSITION;
    float2 uv : TEXCOORD0;
};
Vertex vs(uint id : SV_VertexID) {
    Vertex o;
    o.uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(o.uv * float2(2,-2) + float2(-1,1),0,1);
    return o;
}
Texture2D<float4> image : register(t0);
// Catmull-Rom interpolation, widened for modest reductions. Prefilter large
// reductions with a mip level, so small strokes do not simply fall between taps.
float4 weights(float f, float stepSize) {
    float4 d = abs(float4(1+f,f,1-f,2-f)) / clamp(stepSize,1.0,1.5);
    float4 w = (d < 1) ? ((1.5*d-2.5)*d*d+1) : (((-0.5*d+2.5)*d-4)*d+2);
    return w / dot(w,float4(1,1,1,1));
}
float4 ps(Vertex v) : SV_TARGET {
    uint width,height,levels;
    image.GetDimensions(0,width,height,levels);
    float ratio = max(abs(ddx(v.uv.x))*width,abs(ddy(v.uv.y))*height);
    int level = min(int(levels)-1, int(floor(log2(max(ratio,1.0)) + 0.00001)));
    int2 size = max(int2(width,height) >> level, int2(1,1));
    float2 pos = v.uv * size - 0.5;
    int2 base = int2(floor(pos));
    float2 f = frac(pos);
    float4 wx = weights(f.x,ratio/(1<<level));
    float4 wy = weights(f.y,ratio/(1<<level));
    float3 sum=0,lo=1,hi=0;
    [unroll] for(int y=0; y<4; ++y) {
        [unroll] for(int x=0; x<4; ++x) {
            int2 p=clamp(base+int2(x-1,y-1),int2(0,0),size-1);
            float3 rgb=image.Load(int3(p,level)).rgb;
            sum+=rgb*wx[x]*wy[y];
            if(x>=1 && x<=2 && y>=1 && y<=2) {
                lo=min(lo,rgb); hi=max(hi,rgb);
            }
        }
    }
    // Suppress bright halos around high-contrast desktop text.
    return float4(clamp(sum,lo,hi),1);
}
)hlsl";

class Scaler {
    ComPtr<ID3D11Texture2D> input, back;
    ComPtr<ID3D11ShaderResourceView> srv;
    ComPtr<ID3D11RenderTargetView> rtv;
    ComPtr<ID3D11VertexShader> vertex;
    ComPtr<ID3D11PixelShader> pixel;
    UINT srcW = 0, srcH = 0, dstW = 0, dstH = 0;

    static void check(HRESULT hr) {
        if (FAILED(hr))
            throw hr;
    }
    static ComPtr<ID3DBlob> compile(const char *entry, const char *profile) {
        ComPtr<ID3DBlob> code, errors;
        auto hr = D3DCompile(shader, sizeof(shader) - 1, "desktop_scaler", nullptr, nullptr, entry,
                             profile, D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &code, &errors);
        if (FAILED(hr) && errors)
            OutputDebugStringA(static_cast<const char *>(errors->GetBufferPointer()));
        check(hr);
        return code;
    }
    static const ComPtr<ID3DBlob> &vertexCode() {
        static const auto code = compile("vs", "vs_4_0");
        return code;
    }
    static const ComPtr<ID3DBlob> &pixelCode() {
        static const auto code = compile("ps", "ps_4_0");
        return code;
    }

  public:
    // Compile once, before the first view request starts the encoder.
    static void prepare() {
        vertexCode();
        pixelCode();
    }
    ID3D11Texture2D *setup(ID3D11Device *dev, UINT w, UINT h) {
        srcW = dstW = w;
        srcH = dstH = h;
        D3D11_TEXTURE2D_DESC td{};
        td.Width = w;
        td.Height = h;
        td.ArraySize = td.SampleDesc.Count = 1;
        td.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
        td.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
        td.MiscFlags = D3D11_RESOURCE_MISC_GENERATE_MIPS;
        check(dev->CreateTexture2D(&td, nullptr, &input));
        check(dev->CreateShaderResourceView(input.Get(), nullptr, &srv));
        const auto &vs = vertexCode(), &ps = pixelCode();
        check(dev->CreateVertexShader(vs->GetBufferPointer(), vs->GetBufferSize(), nullptr, &vertex));
        check(dev->CreatePixelShader(ps->GetBufferPointer(), ps->GetBufferSize(), nullptr, &pixel));
        return input.Get();
    }

    void render(ID3D11Device *dev, ID3D11DeviceContext *ctx, IDXGISwapChain *swap, UINT width,
                UINT height) {
        if (!width || !height)
            return;
        if (width != dstW || height != dstH) {
            ctx->OMSetRenderTargets(0, nullptr, nullptr);
            rtv.Reset();
            back.Reset();
            check(swap->ResizeBuffers(0, width, height, DXGI_FORMAT_UNKNOWN, 0));
            dstW = width;
            dstH = height;
        }
        if (!back) {
            check(swap->GetBuffer(0, IID_PPV_ARGS(&back)));
            check(dev->CreateRenderTargetView(back.Get(), nullptr, &rtv));
        }
        if (width == srcW && height == srcH) {
            ctx->CopySubresourceRegion(back.Get(), 0, 0, 0, 0, input.Get(), 0, nullptr);
            return;
        }
        if (width * 2 <= srcW || height * 2 <= srcH)
            ctx->GenerateMips(srv.Get());
        D3D11_VIEWPORT vp{0, 0, float(width), float(height), 0, 1};
        ctx->RSSetViewports(1, &vp);
        ctx->OMSetRenderTargets(1, rtv.GetAddressOf(), nullptr);
        ctx->IASetInputLayout(nullptr);
        ctx->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx->VSSetShader(vertex.Get(), nullptr, 0);
        ctx->PSSetShader(pixel.Get(), nullptr, 0);
        ctx->PSSetShaderResources(0, 1, srv.GetAddressOf());
        ctx->Draw(3, 0);
        ID3D11ShaderResourceView *none = nullptr;
        ctx->PSSetShaderResources(0, 1, &none);
        ctx->OMSetRenderTargets(0, nullptr, nullptr);
    }
};
} // namespace desktop
