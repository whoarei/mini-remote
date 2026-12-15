#pragma once
#include <d3dcompiler.h>
#include <algorithm>
#include <cmath>
#include <cstdint>

// GPU intermediates cover the visible region only. Pan offsets are in scaled
// image pixels; a large zoom must never allocate a full zoomed 4K desktop.
namespace desktop {
using Microsoft::WRL::ComPtr;
struct Crop {
    UINT width = 0, height = 0, left = 0, top = 0;
    int sharpness = 2;
};

inline constexpr char shader[] = R"hlsl(
float4 vs(uint id : SV_VertexID) : SV_POSITION {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2,-2) + float2(-1,1),0,1);
}
Texture2D<float4> image : register(t0);
Texture2D<float4> kernels : register(t1);
cbuffer Params : register(b0) {
    float2 ratio;
    int2 offset;
    int2 source;
    int mip;
    float amount;
};
float3 filterAxis(int2 pixel, bool vertical) {
    float pos = vertical ? (pixel.y + offset.y + 0.5)*ratio.y-0.5
                         : (pixel.x + offset.x + 0.5)*ratio.x-0.5;
    int base = int(floor(pos));
    int phase = int(frac(pos)*512.0+0.5);
    int axis = vertical ? 3 : 0;
    float3 total=0, lo=1, hi=0;
    // The two outer triplets are zero for 1:1 and upsampling. Use the same
    // kernel for all RGB channels so text edges don't acquire colour fringes.
    [unroll] for(int part=0;part<3;part++){
        float4 k=kernels.Load(int3(phase,axis+part,0));
        [unroll] for(int j=0;j<4;j++){
            int d=part*4+j-5;
            int i=clamp(base+d,0,(vertical?source.y:source.x)-1);
            int3 at = vertical?int3(pixel.x,i,0):int3(i,pixel.y,mip);
            float3 c=image.Load(at).rgb;
            total+=k[j]*c;
            if(d==0 || d==1){lo=min(lo,c);hi=max(hi,c);}
        }
    }
    // Constrain ringing on enlargements. During reductions the support
    // extends beyond those two samples, so do not clip the antialiasing filter.
    return (vertical?ratio.y:ratio.x)>1.001 ? saturate(total) : clamp(total,lo,hi);
}
float4 horizontal(float4 p : SV_POSITION) : SV_TARGET {
    return float4(filterAxis(int2(p.xy),false),1);
}
float4 verticalPass(float4 p : SV_POSITION) : SV_TARGET {
    return float4(filterAxis(int2(p.xy),true),1);
}
// Contrast-adaptive sharpening. Use a common luma weight on the four
// neighbours and limit overshoot, especially at dark-on-light text edges.
float4 sharpen(float4 p : SV_POSITION) : SV_TARGET {
    int2 ij=int2(p.xy);
    uint w,h;image.GetDimensions(w,h);
    int2 end=int2(w,h)-1;
    float3 center=image.Load(int3(ij,0)).rgb;
    float3 north=image.Load(int3(max(ij-int2(0,1),0),0)).rgb;
    float3 south=image.Load(int3(min(ij+int2(0,1),end),0)).rgb;
    float3 west=image.Load(int3(max(ij-int2(1,0),0),0)).rgb;
    float3 east=image.Load(int3(min(ij+int2(1,0),end),0)).rgb;
    float3 low=min(center,min(min(north,south),min(west,east)));
    float3 high=max(center,max(max(north,south),max(west,east)));
    float3 luma=float3(.2126,.7152,.0722);
    float lo=dot(low,luma),hi=dot(high,luma);
    float room=saturate(min(lo,1-hi)/max(hi,.0001));
    float contrast=hi-lo;
    float gain=amount*sqrt(room)*smoothstep(.006,.04,contrast);
    float3 detail=(4*center-north-south-west-east)*gain/(1-4*gain);
    float limit=min(.055,contrast*.18);
    return float4(saturate(center+clamp(detail,-limit,limit)),1);
}
)hlsl";

class Scaler {
    struct Surface {
        ComPtr<ID3D11ShaderResourceView> srv;
        ComPtr<ID3D11RenderTargetView> rtv;
        UINT width = 0, height = 0;
        void resize(ID3D11Device *dev, UINT w, UINT h) {
            if (width == w && height == h)
                return;
            srv.Reset();
            rtv.Reset();
            D3D11_TEXTURE2D_DESC d{};
            d.Width = w;
            d.Height = h;
            d.ArraySize = d.MipLevels = d.SampleDesc.Count = 1;
            d.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
            d.BindFlags = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET;
            ComPtr<ID3D11Texture2D> tex;
            check(dev->CreateTexture2D(&d, nullptr, &tex));
            check(dev->CreateShaderResourceView(tex.Get(), nullptr, &srv));
            check(dev->CreateRenderTargetView(tex.Get(), nullptr, &rtv));
            width = w;
            height = h;
        }
    } rows, filtered;
    struct Params {
        float ratio[2];
        int offset[2], source[2], mip;
        float amount;
    };
    static_assert(sizeof(Params) == 32);
    ComPtr<ID3D11Texture2D> input, back, weights;
    ComPtr<ID3D11ShaderResourceView> srv, kernels;
    ComPtr<ID3D11RenderTargetView> rtv;
    ComPtr<ID3D11Buffer> constants;
    ComPtr<ID3D11VertexShader> vertex;
    ComPtr<ID3D11PixelShader> horizontal, vertical, cas;
    UINT srcW = 0, srcH = 0, dstW = 0, dstH = 0;
    float rx = 0, ry = 0;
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
    struct Shaders {
        ComPtr<ID3DBlob> vs = compile("vs", "vs_4_0"), x = compile("horizontal", "ps_4_0"),
                         y = compile("verticalPass", "ps_4_0"), detail = compile("sharpen", "ps_4_0");
    };
    static const Shaders &programs() {
        static const Shaders code;
        return code;
    }
    static double sinc(double x) {
        if (std::abs(x) < 1e-8)
            return 1.;
        double a = x * 3.141592653589793;
        return std::sin(a) / a;
    }
    // Tabulate normalized Lanczos-3 coefficients only when scale changes.
    // A mip prefilter keeps the remaining reduction within 2x per axis.
    void updateWeights(ID3D11DeviceContext *ctx, float x, float y) {
        if (rx == x && ry == y)
            return;
        float table[6][513][4];
        for (int axis = 0; axis < 2; axis++) {
            double step = std::clamp(double(axis ? y : x), 1., 2.);
            for (int phase = 0; phase <= 512; phase++) {
                double taps[12], sum = 0;
                for (int k = 0; k < 12; k++) {
                    double u = (k - 5 - phase / 512.) / step;
                    taps[k] = std::abs(u) < 3 ? sinc(u) * sinc(u / 3) : 0.;
                    sum += taps[k];
                }
                for (int k = 0; k < 12; k++)
                    table[axis * 3 + k / 4][phase][k % 4] = float(taps[k] / sum);
            }
        }
        ctx->UpdateSubresource(weights.Get(), 0, nullptr, table, sizeof(table[0]), 0);
        rx = x;
        ry = y;
    }

  public:
    static void prepare() { (void)programs(); }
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
        td.Width = 513;
        td.Height = 6;
        td.MipLevels = 1;
        td.Format = DXGI_FORMAT_R32G32B32A32_FLOAT;
        td.BindFlags = D3D11_BIND_SHADER_RESOURCE;
        td.MiscFlags = 0;
        check(dev->CreateTexture2D(&td, nullptr, &weights));
        check(dev->CreateShaderResourceView(weights.Get(), nullptr, &kernels));
        D3D11_BUFFER_DESC b{};
        b.ByteWidth = sizeof(Params);
        b.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
        check(dev->CreateBuffer(&b, nullptr, &constants));
        const auto &s = programs();
        check(dev->CreateVertexShader(s.vs->GetBufferPointer(), s.vs->GetBufferSize(), nullptr, &vertex));
        auto create = [&](ID3DBlob *c, ID3D11PixelShader **ps) {
            check(dev->CreatePixelShader(c->GetBufferPointer(), c->GetBufferSize(), nullptr, ps));
        };
        create(s.x.Get(), &horizontal);
        create(s.y.Get(), &vertical);
        create(s.detail.Get(), &cas);
        return input.Get();
    }
    void render(ID3D11Device *dev, ID3D11DeviceContext *ctx, IDXGISwapChain *swap, UINT width,
                UINT height, Crop region = {}) {
        if (!width || !height)
            return;
        if (!region.width || !region.height)
            region = {width, height};
        if (width > region.width || height > region.height || region.left > region.width - width ||
            region.top > region.height - height)
            throw E_INVALIDARG;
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
        if (region.width == srcW && region.height == srcH) {
            D3D11_BOX box{region.left, region.top, 0, region.left + width, region.top + height, 1};
            ctx->CopySubresourceRegion(back.Get(), 0, 0, 0, 0, input.Get(), 0, &box);
            return;
        }
        int mip = 0;
        while ((srcW >> (mip + 1)) >= region.width && (srcH >> (mip + 1)) >= region.height)
            ++mip;
        if (mip)
            ctx->GenerateMips(srv.Get());
        int mw = int(srcW >> mip), mh = int(srcH >> mip);
        constexpr float strengths[] = {0, .074f, .132f, .182f};
        float scale = float(region.width) / srcW;
        float strength = strengths[std::clamp(region.sharpness, 0, 3)];
        // Fine lines are vulnerable to halos at near-native scales.
        if (scale >= .75f && scale < 1.f)
            strength *= .75f;
        else if (scale < .5f)
            strength *= .85f;
        Params p{{float(mw) / region.width, float(mh) / region.height},
                 {int(region.left), int(region.top)},
                 {mw, mh},
                 mip,
                 strength};
        updateWeights(ctx, p.ratio[0], p.ratio[1]);
        ctx->UpdateSubresource(constants.Get(), 0, nullptr, &p, 0, 0);
        ctx->PSSetConstantBuffers(0, 1, constants.GetAddressOf());
        ctx->IASetInputLayout(nullptr);
        ctx->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx->VSSetShader(vertex.Get(), nullptr, 0);
        auto pass = [&](ID3D11ShaderResourceView *src, ID3D11RenderTargetView *dst, ID3D11PixelShader *ps,
                        UINT lines) {
            D3D11_VIEWPORT vp{0, 0, float(width), float(lines), 0, 1};
            ctx->RSSetViewports(1, &vp);
            ctx->OMSetRenderTargets(1, &dst, nullptr);
            ctx->PSSetShader(ps, nullptr, 0);
            ID3D11ShaderResourceView *textures[] = {src, kernels.Get()};
            ctx->PSSetShaderResources(0, 2, textures);
            ctx->Draw(3, 0);
            ID3D11ShaderResourceView *none[2]{};
            ctx->PSSetShaderResources(0, 2, none);
            ctx->OMSetRenderTargets(0, nullptr, nullptr);
        };
        rows.resize(dev, width, mh);
        pass(srv.Get(), rows.rtv.Get(), horizontal.Get(), mh);
        if (strength > 0)
            filtered.resize(dev, width, height);
        pass(rows.srv.Get(), strength > 0 ? filtered.rtv.Get() : rtv.Get(), vertical.Get(), height);
        if (strength > 0)
            pass(filtered.srv.Get(), rtv.Get(), cas.Get(), height);
    }
};
} // namespace desktop
