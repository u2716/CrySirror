// SPDX-License-Identifier: MPL-2.0
// Shared hit-lighting API over the renderer's original light buffer. No new
// engine-private light representation or camera-cluster culling at bounce hits.
struct BounceLight {
    position_range:vec4<f32>, direction_kind:vec4<f32>, intensity:vec4<f32>,
    cone:vec4<f32>, right:vec4<f32>, up:vec4<f32>,
    shadow_strength:f32, radius_sq:f32, projection:u32,
}
@group(0) @binding(12) var<storage,read> bounce_lights:array<BounceLight>;
// Original RSX half destinations round the signed normalized radius and
// LUT sample. Implement binary16 round-to-even without requiring Metal
// SHADER_FLOAT16_IN_FLOAT32 (ordinary WGSL f32 and u32 are sufficient).
fn radial_half(v:f32)->f32 {
    let m=abs(v);
    let bits=bitcast<u32>(m);
    if m >= 0.00006103515625 {
        return sign(v)*bitcast<f32>((bits+4095u+((bits>>13u)&1u))&0xffffe000u);
    }
    let span=m*16777216.;
    let floor_span=floor(span);
    let fraction=span-floor_span;
    let round_up=fraction>0.5 || (fraction==0.5 && (u32(floor_span)&1u)!=0u);
    return sign(v)*(floor_span+select(0.,1.,round_up))*0.000000059604644775390625;
}

// Local axes store the aperture half-extents. Squared length after
// mapping the unit cube to a sphere is 1 - product(1 - coordinate^2).
fn rect_distance_sq(delta:vec3<f32>, right:vec3<f32>, up:vec3<f32>, axial:f32, r:f32)->f32 {
    let half_size=max(vec2<f32>(length(right),length(up)),vec2<f32>(1e-6));
    let lateral=vec2<f32>(dot(delta,right),dot(delta,up))/half_size;
    let unit=vec3<f32>(lateral/(half_size+vec2<f32>(r)),axial/r);
    let tail=max(vec3<f32>(1.)-unit*unit,vec3<f32>(0.));
    return 1.-tail.x*tail.y*tail.z;
}

fn bounce_local(point:vec3<f32>,n:vec3<f32>,count:u32)->vec3<f32> {
    var sum=vec3<f32>(0.0);
    for(var k=0u;k<count;k++) {
        let li=bounce_lights[k];
        let kind=li.direction_kind.w;
        let range=li.position_range.w;
        var p=li.position_range.xyz;
        let delta=point-p;
        let center2=dot(delta,delta);
        // Bounce irradiance has no direct specular term.
        if (li.projection & 4u)!=0u {continue;}
        let projection=li.projection & 3u;
        let parallel=projection==2u;
        let box_range=(li.projection & 32u)!=0u && kind==2.;
        let axial=dot(delta,li.direction_kind.xyz);
        if projection!=0u {
            let extent=select(axial,1.,parallel);
            let x=li.right.xyz; let y=li.up.xyz;
            if axial<=0. || axial>=range || abs(dot(delta,x))>extent*dot(x,x)
                || abs(dot(delta,y))>extent*dot(y,y) {continue;}
        }
        if !parallel && !box_range && center2>=range*range {continue;}
        let exponent=li.cone.z;
        let q=center2/(range*range);
        if kind>2.5 {
            var shape=pow(clamp(1.0-q*q,0.0,1.0),2.0);
            if exponent>0.0 {shape=pow(clamp(1.0-q,0.0,1.0),exponent);}
            else if exponent<0.0 {shape=pow(clamp(1.0-sqrt(center2)/range,0.0,1.0),-exponent-1.0);}
            let cosine=select(max(dot(n,-li.direction_kind.xyz),0.0),1.0,kind>3.5);
            sum+=li.intensity.rgb*(shape*cosine);
            continue;
        }
        if kind>1.5 {
            let hx=max(length(li.right.xyz),1e-5); let hy=max(length(li.up.xyz),1e-5);
            let ax=li.right.xyz/hx; let ay=li.up.xyz/hy;
            p+=ax*clamp(dot(delta,ax),-hx,hx)+ay*clamp(dot(delta,ay),-hy,hy);
        }
        let to=p-point;
        let d2=max(dot(to,to),1e-4);
        let distance=select(sqrt(d2),axial,parallel);
        let l=select(to/sqrt(d2),-li.direction_kind.xyz,parallel);
        let falloff_d2=max(dot(to,to)+li.radius_sq,1e-4);
        var emit=1.0;
        if kind>1.5 {emit=max(dot(li.direction_kind.xyz,-l),0.0);}
        else if kind>0.5 && projection==0u {
            let angle=select(dot(li.direction_kind.xyz,-l),axial*inverseSqrt(falloff_d2),li.radius_sq>0.);
            let c=clamp((angle-li.cone.x)*li.cone.y,0.0,1.0);
            emit=c*c;
        }
        let cosine=max(dot(n,l),0.0);
        if cosine<=0.0 || emit<=0.0 {continue;}
        var r=select(d2,axial*axial,parallel)/(range*range);
        if box_range {
            r=rect_distance_sq(delta,li.right.xyz,li.up.xyz,axial,range);
            if r>=1. {continue;}
        }
        var attenuation=pow(clamp(1.0-r*r,0.0,1.0),2.0)/select(falloff_d2,1.,parallel);
        if (li.projection & 16u)!=0u {attenuation=1./select(falloff_d2,1.,parallel);}
        if exponent>0.0 {attenuation=pow(clamp(1.0-r,0.0,1.0),exponent);}
        else if exponent == -100. {
            let u=radial_half(1.+radial_half(-min(distance/range,1.)));
            attenuation=radial_half(clamp((256.*u-.5)/255.,0.,1.));
        } else if exponent<0.0 {attenuation=pow(clamp(1.0-distance/range,0.0,1.0),-exponent-1.0);}
        let visibility=visible_local(point+n*0.002,l,max(distance-0.004,0.0001));
        sum+=li.intensity.rgb*(emit*cosine*attenuation*mix(1.0, visibility, li.shadow_strength));
    }
    return sum;
}
