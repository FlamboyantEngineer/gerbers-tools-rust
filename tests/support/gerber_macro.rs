//! KiCad's rounded rectangle with a 0.25 mm corner radius. The four discs
//! have centres at the given offsets on either side of the origin.

pub(super) fn round_rect(x: f64, y: f64) -> String {
    let template = "%AMRoundRect*0 Rectangle with rounded corners*4,1,4,$2,$3,$4,$5,$6,$7,$8,$9,$2,$3,0*\
        1,1,$1+$1,$2,$3*1,1,$1+$1,$4,$5*1,1,$1+$1,$6,$7*1,1,$1+$1,$8,$9*\
        20,1,$1+$1,$2,$3,$4,$5,0*20,1,$1+$1,$4,$5,$6,$7,0*20,1,$1+$1,$6,$7,$8,$9,0*\
        20,1,$1+$1,$8,$9,$2,$3,0*%";
    format!("{template}%ADD10RoundRect,0.25X-{x}X{y}X-{x}X-{y}X{x}X-{y}X{x}X{y}X0*%")
}
