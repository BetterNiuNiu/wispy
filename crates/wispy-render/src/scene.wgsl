struct Globals { clock: vec4<f32>, fit: vec4<f32>, wind: vec4<f32>, wind_sample: vec4<f32> }
struct Effect { v: array<vec4<f32>,8> }
struct Layer { rect: vec4<f32>, style: vec4<f32>, crop: vec4<f32>, variant_crop: vec4<f32> }
@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var<storage,read> effects: array<Effect>;
@group(0) @binding(2) var<storage,read> nodes: array<vec4<f32>>;
@group(1) @binding(0) var<uniform> layer: Layer;
@group(1) @binding(1) var image: texture_2d<f32>;
@group(1) @binding(2) var image_sampler: sampler;
@group(1) @binding(3) var<storage,read> weights: array<f32>;
@group(1) @binding(4) var variant_image: texture_2d<f32>;
const TAU: f32 = 6.28318530718;
fn hash(seed:u32)->f32 {
    var x=seed+0x9e3779b9u; x=(x^(x>>16u))*0x85ebca6bu;
    x=(x^(x>>13u))*0xc2b2ae35u; return f32((x^(x>>16u))>>8u)/16777216.;
}
fn noise(t:f32,seed:u32)->f32 {
    let i=i32(floor(t));let a=hash(seed+bitcast<u32>(i));let b=hash(seed+bitcast<u32>(i+1));
    let f=fract(t);return mix(a,b,f*f*(3.-2.*f))*2.-1.;
}
fn wind_at(p:vec2<f32>)->vec2<f32> {
    // Match the physics solver's world-space sampling (one unit = 1000 px).
    let t=g.clock.x*g.wind.w+p.x*0.00031+p.y*0.00019;
    let angle=g.wind.x+noise(t*0.41,81u)*g.wind.z;
    return vec2<f32>(cos(angle),sin(angle))*g.wind.y*(1.+g.wind.z*noise(t,17u));
}
fn clip(p:vec2<f32>)->vec4<f32> {return vec4<f32>(p*g.fit.xy+g.fit.zw,0.,1.);}
fn parallax(e:Effect)->vec2<f32> {
    let drift=vec2<f32>(sin(g.clock.x*0.23),cos(g.clock.x*0.17))*e.v[0].w;
    return (e.v[1].xy*e.v[0].y+drift)*layer.style.w;
}
struct Out {
    @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32>,
    @location(1) local: vec2<f32>, @location(2) @interpolate(flat) kind: u32,
    @location(3) opacity: f32,
}
@vertex fn vs(@location(0) p:vec2<f32>,@location(1) uv:vec2<f32>,@builtin(vertex_index) vertex:u32)->Out {
    var delta=vec2<f32>(0.);
    for(var j=0u;j<u32(layer.style.y);j++) {
        let e=effects[u32(layer.style.x)+j];let a=e.v[0];let weight=weights[vertex*u32(layer.style.y)+j];
        switch u32(a.x) {
            case 1u: {
                let phase=g.clock.x*a.z*TAU+hash(u32(a.w))*TAU+p.y*0.006;
                let primary=wind_at(p)*(0.6+0.4*noise(g.clock.x*a.z+p.y*0.002,u32(a.w)));
                let secondary=vec2<f32>(sin(phase*1.71)*0.11,cos(phase*1.37)*0.04);
                delta+=(primary+secondary)*a.y*weight;
            }
            case 2u: {
                let t=clamp(dot(p-e.v[1].xy,e.v[1].zw)/e.v[2].x,0.,1.)*a.z;
                let lo=u32(floor(t));let hi=min(lo+1u,u32(a.z));
                delta+=mix(nodes[u32(a.y)+lo].xy,nodes[u32(a.y)+hi].xy,fract(t))*weight;
            }
            case 3u: {delta+=(p-e.v[1].xy)*vec2<f32>(a.z*0.55,a.z)*sin(g.clock.x/a.y*TAU)*weight;}
            case 5u: {
                delta+=parallax(e);
            }
            default: {}
        }
    }
    var out:Out;out.position=clip(p+delta);out.uv=uv;out.local=vec2<f32>(0.);out.kind=0u;out.opacity=layer.style.z;return out;
}
@fragment fn fs(in:Out)->@location(0) vec4<f32> {
    let dx=dpdx(in.uv);let dy=dpdy(in.uv);
    let base_uv=in.uv*layer.crop.zw+layer.crop.xy;
    var base=textureSampleGrad(image,image_sampler,base_uv,dx*layer.crop.zw,dy*layer.crop.zw);
    base.a*=select(0.,1.,all(base_uv>=vec2<f32>(0.))&&all(base_uv<=vec2<f32>(1.)));
    var uv=in.uv;var blink=0.;var glow=vec3<f32>(0.);var tint=vec3<f32>(1.);var has_flow=false;
    for(var j=0u;j<u32(layer.style.y);j++) {
        let e=effects[u32(layer.style.x)+j];let a=e.v[0];
        if a.x==4. {blink=a.y;}
        if a.x==6. {
            has_flow=true;
            let direction=vec2<f32>(cos(a.y),sin(a.y));let q=in.uv*a.w-direction*g.clock.x*a.z;
            let field=vec2<f32>(noise(q.x+q.y*0.6+g.clock.x*a.z,31u),noise(q.y-q.x*0.4-g.clock.x*a.z,73u));
            uv+=direction*sin(dot(q,vec2<f32>(1.3,0.7)))*e.v[1].x+field*e.v[1].x;
        }
        if a.x==8. {
            let phase=g.clock.x/a.w*TAU;var intensity=(0.5+0.5*sin(phase))*a.z;
            if a.y==1. {intensity=(0.6+0.25*sin(phase+in.uv.x*9.)+0.15*noise(g.clock.x*1.7+in.uv.y*5.,123u))*a.z;}
            if a.y==2. {tint*=mix(vec3<f32>(0.55,0.65,0.9),vec3<f32>(1.,0.95,0.83),0.5+0.5*sin(phase));}
            glow+=e.v[1].rgb*intensity;
        }
    }
    let flow_uv=uv*layer.crop.zw+layer.crop.xy;
    var flowing=textureSampleGrad(image,image_sampler,flow_uv,dx*layer.crop.zw,dy*layer.crop.zw);
    flowing.a*=select(0.,1.,all(flow_uv>=vec2<f32>(0.))&&all(flow_uv<=vec2<f32>(1.)));
    var opacity=base.a;
    if has_flow {opacity=mix(base.a,flowing.a,0.7)*smoothstep(0.,0.02,base.a);}
    let color=vec4<f32>(mix(base.rgb,flowing.rgb,flowing.a),opacity);
    let variant_uv=in.uv*layer.variant_crop.zw+layer.variant_crop.xy;
    var variant=textureSampleGrad(variant_image,image_sampler,variant_uv,dx*layer.variant_crop.zw,dy*layer.variant_crop.zw);
    variant.a*=select(0.,1.,all(variant_uv>=vec2<f32>(0.))&&all(variant_uv<=vec2<f32>(1.)));
    let alpha=mix(color.a,variant.a,blink);let premul=mix(color.rgb*color.a,variant.rgb*variant.a,blink);
    return vec4<f32>(premul/max(alpha,0.00001)*tint+glow,alpha*in.opacity);
}
@vertex fn particle_vs(@builtin(vertex_index) vertex:u32,@builtin(instance_index) instance:u32)->Out {
    let effect_index=instance>>16u;let id=instance&65535u;let e=effects[effect_index];
    let seed=id+effect_index*7919u;let r=vec4<f32>(hash(seed),hash(seed+1u),hash(seed+2u),hash(seed+3u));
    let speed=mix(e.v[1].z,e.v[1].w,r.z);let size=mix(e.v[1].x,e.v[1].y,r.w);
    let t=g.clock.x;let area=e.v[2];let wind=vec2<f32>(cos(g.wind.x),sin(g.wind.x))*g.wind.y;
    let gust=(wind_at(area.xy+area.zw*0.5)-wind)*size*e.v[0].w*3.;
    let travel=vec2<f32>(wind.x*speed*e.v[0].w*t+sin(t*0.7+r.y*TAU)*size*2.,speed*t+wind.y*speed*e.v[0].w*t)+gust;
    let center=area.xy+fract(r.xy+travel/area.zw)*area.zw;
    let corners=array<vec2<f32>,6>(vec2<f32>(-1.,-1.),vec2<f32>(-1.,1.),vec2<f32>(1.,-1.),vec2<f32>(1.,-1.),vec2<f32>(-1.,1.),vec2<f32>(1.,1.));
    let local=corners[vertex];var offset=local*size*0.5;let kind=u32(e.v[0].y);
    if kind==2u {offset*=vec2<f32>(0.14,2.5);}
    if kind==0u {let angle=t*(0.7+r.z)+r.x*TAU;offset=vec2<f32>(offset.x*cos(angle)-offset.y*sin(angle),offset.x*sin(angle)+offset.y*cos(angle));offset.x*=0.45+abs(sin(t+r.z*TAU))*0.55;}
    var displacement=vec2<f32>(0.);
    for(var j=0u;j<u32(layer.style.y);j++) {let effect=effects[u32(layer.style.x)+j];if effect.v[0].x==5. {displacement+=parallax(effect);}}
    var out:Out;out.position=clip(center+offset+displacement);out.uv=local;out.local=local;out.kind=kind;out.opacity=layer.style.z;return out;
}
@fragment fn particle_fs(in:Out)->@location(0) vec4<f32> {
    let p=in.local;var a=1.-smoothstep(0.5,1.,length(p));var color=vec3<f32>(0.97,0.68,0.76);
    if in.kind==0u {a=1.-smoothstep(0.65,1.,length(p*vec2<f32>(1.,1.35)));}
    if in.kind==1u {color=vec3<f32>(0.92,0.96,1.);}
    if in.kind==2u {color=vec3<f32>(0.65,0.8,0.95);a=(1.-abs(p.x))*(1.-abs(p.y))*0.5;}
    if in.kind==3u {color=vec3<f32>(1.,0.9,0.6);a*=0.35;}
    return vec4<f32>(color,a*in.opacity*0.85);
}
