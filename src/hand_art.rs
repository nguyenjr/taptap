const GLOVE_PATH: &str = "M 76 108 L 76 34 C 76 14, 104 14, 104 34 L 104 88 C 106 72, 128 72, 130 88 C 134 76, 154 78, 154 94 C 158 84, 176 90, 174 108 C 174 136, 160 156, 146 164 L 86 164 C 72 154, 62 140, 46 124 C 30 108, 48 86, 66 102 Z";
const KNUCKLE_LEFT: &str = "M 122 130 C 120 142, 118 150, 118 156";
const KNUCKLE_RIGHT: &str = "M 142 134 C 138 145, 132 152, 127 157";
const GINGERBREAD_PATH: &str = "M 76 108 L 76 34 C 76 14, 104 14, 104 34 L 104 88 C 106 72, 128 72, 130 88 C 134 76, 154 78, 154 94 C 158 84, 176 90, 174 108 C 174 144, 166 174, 156 190 C 150 198, 139 200, 126 200 L 90 200 C 76 200, 70 189, 72 173 C 64 160, 52 148, 42 132 C 28 114, 26 96, 42 90 C 52 86, 62 96, 70 106 Z";
const CUFF_SQUIGGLE: &str = "M 86 174 Q 93 165, 100 174 T 114 174 T 128 174 T 142 174 T 150 172";
const KITSUNE_PATH: &str = "M 74 96 C 72 46, 76 22, 90 22 C 104 22, 108 46, 108 82 C 116 62, 136 64, 138 88 C 146 78, 162 86, 160 114 C 158 146, 146 166, 136 174 L 86 174 C 70 162, 56 142, 48 120 C 38 98, 56 84, 74 96 Z";
const KITSUNE_TUFT: &str = "M 60 180 L 68 144 L 86 156 L 102 134 L 120 152 L 138 136 L 158 180 Z";
const CERAMIC_PATH: &str = "M 76 104 L 77 36 C 77 18, 103 18, 103 36 L 105 84 C 109 66, 129 68, 130 88 C 135 74, 153 76, 153 94 C 157 84, 171 90, 170 110 C 168 136, 156 154, 142 162 L 86 162 C 72 152, 58 136, 46 120 C 35 104, 52 86, 66 100 Z";
const CERAMIC_PALM: &str =
    "M 78 110 Q 116 102, 154 116 Q 156 144, 140 158 L 86 158 Q 72 140, 78 110 Z";
const KITSUNE_TRANSFORM: &str = "translate(90, 22) scale(1.12) translate(-90, -22)";
const CERAMIC_TRANSFORM: &str = "translate(90, 22) scale(1.10) translate(-90, -22)";
const FOAM_TRANSFORM: &str = "translate(90, 22) scale(-0.195, 0.195) translate(-486, -30)";
const FOAM_OUTLINE_PATH: &str = "M516,41 L540,59 L550,85 L573,501 L639,619 L632,685 L606,769 L568,841 L529,884 L528,951 L519,962 L146,962 L139,954 L139,849 L99,798 L77,735 L65,498 L80,480 L119,465 L154,463 L174,473 L180,435 L208,414 L254,404 L287,410 L294,373 L321,352 L367,341 L413,351 L425,80 L458,43Z";
const FOAM_OUTER_PATH: &str = "M535,9 L506,0 L458,4 L424,20 L399,47 L386,91 L375,304 L290,326 L255,368 L191,381 L166,395 L142,426 L63,447 L30,486 L25,523 L36,587 L40,737 L58,798 L102,865 L105,969 L132,996 L536,995 L563,963 L566,901 L607,849 L641,781 L671,679 L675,610 L610,490 L586,76 L569,35Z";
const FOAM_FILL_PATH: &str = "M133,484 L114,488 L91,498 L84,507 L83,523 L93,581 L118,670 L128,692 L133,698 L142,702 L152,702 L175,698 L201,687 L207,678 L208,667 L201,625 L178,535 L167,502 L162,492 L156,486 L151,484Z M530,487 L368,454 L366,495 L382,534 L421,565 L484,591 L501,654 L494,667 L408,691 L400,687 L403,670 L474,648 L463,607 L449,623 L407,638 L364,640 L346,632 L340,654 L320,672 L271,685 L229,676 L210,706 L174,720 L140,723 L113,707 L92,659 L96,722 L112,777 L142,823 L181,859 L175,872 L160,868 L161,941 L507,940 L508,897 L493,901 L487,888 L531,854 L570,797 L600,724 L618,640 L617,617 L585,557Z M256,425 L226,430 L204,439 L199,444 L195,453 L195,477 L200,515 L216,592 L233,647 L237,655 L248,663 L270,664 L292,660 L315,651 L324,639 L325,624 L317,571 L289,449 L283,435 L277,429 L266,425Z M369,362 L330,371 L319,376 L313,382 L308,394 L309,425 L314,461 L333,551 L348,599 L353,609 L364,618 L392,619 L430,609 L438,605 L444,598 L409,582 L379,561 L360,539 L348,512 L344,485 L345,464 L350,438 L354,433 L365,431 L422,439 L415,403 L403,371 L392,363Z M480,58 L457,68 L449,77 L444,92 L436,208 L433,393 L446,445 L529,464 L551,477 L542,244 L528,81 L523,71 L507,60Z";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandStyle(u8);

impl Default for HandStyle {
    /// The first registry row, Classic, is the default Hand.
    fn default() -> Self {
        Self::CLASSIC
    }
}

impl HandStyle {
    pub const CLASSIC: Self = Self(0);
    #[cfg(test)]
    pub const GINGERBREAD: Self = Self(1);
    #[cfg(test)]
    pub const KITSUNE: Self = Self(2);
    #[cfg(test)]
    pub const CERAMIC: Self = Self(3);
    #[cfg(test)]
    pub const FOAM_FINGER: Self = Self(4);

    pub fn from_index(index: u8) -> Self {
        if (index as usize) < HAND_STYLES.len() {
            Self(index)
        } else {
            Self::default()
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        HAND_STYLES
            .iter()
            .position(|binding| binding.id == id)
            .map(|index| Self(index as u8))
    }

    pub fn as_u8(self) -> u8 {
        Self::from_index(self.0).0
    }

    pub fn as_index(self) -> usize {
        self.as_u8() as usize
    }

    pub fn binding(self) -> &'static HandStyleBinding {
        &HAND_STYLES[self.as_index()]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct HandArtParams {
    pub outline: f32,
    pub knuckle: f32,
    pub finger: f32,
}

impl HandArtParams {
    pub const fn new(outline: f32, knuckle: f32, finger: f32) -> Self {
        Self {
            outline,
            knuckle,
            finger,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ArmSpec {
    pub gradient_top: &'static str,
    pub gradient_bottom: &'static str,
    pub path: &'static str,
}

pub struct HandStyleBinding {
    pub id: &'static str,
    pub menu_id: &'static str,
    pub label: &'static str,
    pub markup: fn(HandArtParams) -> String,
    pub silhouette: fn() -> String,
    pub arm: ArmSpec,
}

pub const HAND_STYLES: &[HandStyleBinding] = &[
    HandStyleBinding {
        id: "classic",
        menu_id: "hand-classic",
        label: "Classic",
        markup: glove_markup,
        silhouette: glove_silhouette,
        arm: ArmSpec {
            gradient_top: "185",
            gradient_bottom: "295",
            path: "M 88 182 L 146 182 L 154 295 L 80 295 Z",
        },
    },
    HandStyleBinding {
        id: "gingerbread",
        menu_id: "hand-gingerbread",
        label: "Gingerbread",
        markup: gingerbread_markup,
        silhouette: gingerbread_silhouette,
        arm: ArmSpec {
            gradient_top: "194",
            gradient_bottom: "302",
            path: "M 88 192 L 146 192 L 154 302 L 80 302 Z",
        },
    },
    HandStyleBinding {
        id: "kitsune",
        menu_id: "hand-kitsune",
        label: "Kitsune",
        markup: kitsune_markup,
        silhouette: kitsune_silhouette,
        arm: ArmSpec {
            gradient_top: "194",
            gradient_bottom: "304",
            path: "M 81 192 L 148 192 L 155 304 L 74 304 Z",
        },
    },
    HandStyleBinding {
        id: "ceramic",
        menu_id: "hand-ceramic",
        label: "Ceramic",
        markup: ceramic_markup,
        silhouette: ceramic_silhouette,
        arm: ArmSpec {
            gradient_top: "192",
            gradient_bottom: "302",
            path: "M 81 190 L 150 190 L 157 302 L 74 302 Z",
        },
    },
    HandStyleBinding {
        id: "foam",
        menu_id: "hand-foam",
        label: "Foam Finger",
        markup: foam_markup,
        silhouette: foam_silhouette,
        arm: ArmSpec {
            gradient_top: "204",
            gradient_bottom: "308",
            path: "M 82 202 L 156 202 L 162 308 L 76 308 Z",
        },
    },
];

pub fn hand_markup(style: HandStyle, params: HandArtParams) -> String {
    (style.binding().markup)(params)
}

fn finger_lines(finger: f32, stroke: &str) -> String {
    [94, 109, 124, 139]
        .iter()
        .map(|x| {
            format!(
                r##"<line x1="{x}" y1="166" x2="{x}" y2="180" stroke="{stroke}" stroke-width="{finger}" stroke-linecap="round" />"##
            )
        })
        .collect::<String>()
}

pub fn glove_markup(params: HandArtParams) -> String {
    let path = GLOVE_PATH;
    let left = KNUCKLE_LEFT;
    let right = KNUCKLE_RIGHT;
    let fingers = finger_lines(params.finger, "#000000");
    let outline = params.outline;
    let knuckle = params.knuckle;
    format!(
        r##"<path d="{path}" fill="#FFFFFF" stroke="#000000" stroke-width="{outline}" stroke-linejoin="round" stroke-linecap="round" />
<path d="{left}" fill="none" stroke="#000000" stroke-width="{knuckle}" stroke-linecap="round" />
<path d="{right}" fill="none" stroke="#000000" stroke-width="{knuckle}" stroke-linecap="round" />
<rect x="76" y="158" width="80" height="30" rx="10" fill="#FFFFFF" stroke="#000000" stroke-width="{outline}" stroke-linejoin="round" />
{fingers}"##
    )
}

pub fn gingerbread_markup(params: HandArtParams) -> String {
    let path = GINGERBREAD_PATH;
    let squiggle = CUFF_SQUIGGLE;
    let ink = params.outline + 8.5;
    format!(
        r##"<defs><clipPath id="cookie-clip"><path d="{path}" /></clipPath></defs>
<path d="{path}" fill="#C19A6B" stroke="#000000" stroke-width="{ink}" stroke-linejoin="round" stroke-linecap="round" />
<path d="{path}" fill="none" stroke="#FFFFFF" stroke-width="11" stroke-linejoin="round" stroke-linecap="round" clip-path="url(#cookie-clip)" />
<circle cx="106" cy="116" r="4.5" fill="#FF4136" />
<circle cx="127" cy="116" r="4.5" fill="#2ECC40" />
<circle cx="148" cy="119" r="4.5" fill="#0074D9" />
<path d="{squiggle}" fill="none" stroke="#FFFFFF" stroke-width="5.5" stroke-linecap="round" stroke-linejoin="round" />"##
    )
}

pub fn glove_silhouette() -> String {
    let path = GLOVE_PATH;
    format!(
        r##"<path d="{path}" fill="#000000" />
<rect x="76" y="158" width="80" height="30" rx="10" fill="#000000" />"##
    )
}

pub fn gingerbread_silhouette() -> String {
    format!(
        r##"<path d="{path}" fill="#000000" />"##,
        path = GINGERBREAD_PATH
    )
}

pub fn kitsune_markup(params: HandArtParams) -> String {
    let tf = KITSUNE_TRANSFORM;
    let path = KITSUNE_PATH;
    let tuft = KITSUNE_TUFT;
    let outline = params.outline + 1.0;
    let cuff_outline = (outline * 0.85).max(4.5);
    format!(
        r##"<g transform="{tf}">
  <defs><clipPath id="kitsune-clip"><path d="{path}" /></clipPath></defs>
  <path d="{path}" fill="#EA580C" />
  <g clip-path="url(#kitsune-clip)">
    <rect x="60" y="10" width="120" height="42" fill="#292524" />
    <ellipse cx="126" cy="72" rx="16" ry="12" fill="#292524" />
    <ellipse cx="152" cy="88" rx="15" ry="12" fill="#292524" />
    <ellipse cx="48" cy="100" rx="16" ry="12" fill="#292524" />
    <path d="{tuft}" fill="#FEF3C7" />
  </g>
  <path d="{path}" fill="none" stroke="#000000" stroke-width="{outline}" stroke-linejoin="round" stroke-linecap="round" />
  <line x1="86" y1="64" x2="86" y2="106" stroke="#FDBA74" stroke-width="4" stroke-linecap="round" />
  <rect x="82" y="166" width="60" height="16" rx="6" fill="#292524" stroke="#000000" stroke-width="{cuff_outline}" stroke-linejoin="round" />
</g>"##
    )
}

pub fn kitsune_silhouette() -> String {
    format!(
        r##"<g transform="{tf}">
  <path d="{path}" fill="#000000" />
  <rect x="82" y="166" width="60" height="16" rx="6" fill="#000000" />
</g>"##,
        tf = KITSUNE_TRANSFORM,
        path = KITSUNE_PATH
    )
}

pub fn ceramic_markup(params: HandArtParams) -> String {
    let tf = CERAMIC_TRANSFORM;
    let path = CERAMIC_PATH;
    let palm = CERAMIC_PALM;
    let outline = params.outline + 1.5;
    let seam = (outline * 0.5).max(3.0);
    format!(
        r##"<g transform="{tf}">
  <path d="{path}" fill="#1E293B" stroke="#000000" stroke-width="{outline}" stroke-linejoin="round" stroke-linecap="round" />
  <rect x="79" y="25" width="22" height="20" rx="8" fill="#22D3EE" stroke="#000000" stroke-width="{seam}" />
  <rect x="78" y="49" width="24" height="28" rx="5" fill="#F8FAFC" stroke="#000000" stroke-width="{seam}" />
  <rect x="79" y="81" width="24" height="24" rx="5" fill="#E2E8F0" stroke="#000000" stroke-width="{seam}" />
  <rect x="107" y="73" width="21" height="30" rx="6" fill="#E2E8F0" stroke="#000000" stroke-width="{seam}" />
  <rect x="132" y="82" width="19" height="28" rx="6" fill="#CBD5E1" stroke="#000000" stroke-width="{seam}" />
  <rect x="154" y="94" width="14" height="26" rx="5" fill="#CBD5E1" stroke="#000000" stroke-width="{seam}" />
  <path d="{palm}" fill="#F8FAFC" stroke="#000000" stroke-width="{seam}" stroke-linejoin="round" />
  <rect x="48" y="100" width="20" height="32" rx="7" transform="rotate(-37 58 116)" fill="#F1F5F9" stroke="#000000" stroke-width="{seam}" />
  <rect x="96" y="134" width="34" height="6" rx="3" fill="#22D3EE" />
  <rect x="82" y="160" width="64" height="22" rx="6" fill="#334155" stroke="#000000" stroke-width="{outline}" stroke-linejoin="round" />
  <line x1="103" y1="162" x2="103" y2="180" stroke="#000000" stroke-width="{seam}" />
  <line x1="125" y1="162" x2="125" y2="180" stroke="#000000" stroke-width="{seam}" />
</g>"##
    )
}

pub fn ceramic_silhouette() -> String {
    format!(
        r##"<g transform="{tf}">
  <path d="{path}" fill="#000000" />
  <rect x="82" y="160" width="64" height="22" rx="6" fill="#000000" />
</g>"##,
        tf = CERAMIC_TRANSFORM,
        path = CERAMIC_PATH
    )
}

pub fn foam_markup(_params: HandArtParams) -> String {
    let tf = FOAM_TRANSFORM;
    let white = FOAM_OUTLINE_PATH;
    let outer = FOAM_OUTER_PATH;
    let fill = FOAM_FILL_PATH;
    // Pure vector "#1" drawn upright inside the mirrored palm so it renders
    // identically without relying on system fonts.
    format!(
        r##"<g transform="{tf}">
  <path d="{white}" fill="#FFFFFF" />
  <path d="{fill} {outer} {white}" fill="#B60000" fill-rule="evenodd" />
  <g transform="translate(334, 820) scale(-1, 1)" fill="#FFFFFF">
    <path d="M-76,-42 L-38,-42 L-33,-72 L-16,-72 L-21,-42 L10,-42 L15,-72 L32,-72 L27,-42 L56,-42 L56,-24 L24,-24 L17,12 L49,12 L49,30 L14,30 L9,62 L-8,62 L-3,30 L-34,30 L-39,62 L-56,62 L-51,30 L-80,30 L-80,12 L-48,12 L-41,-24 L-76,-24 Z M-24,-24 L-31,12 L0,12 L7,-24 Z" fill-rule="evenodd" transform="translate(-26, 0) scale(0.92)" />
    <path d="M36,-50 L18,-36 L18,-56 L40,-72 L60,-72 L60,62 L38,62 Z" transform="translate(20, 4) scale(1.0)" />
  </g>
</g>"##
    )
}

pub fn foam_silhouette() -> String {
    let tf = FOAM_TRANSFORM;
    let outer = FOAM_OUTER_PATH;
    format!(
        r##"<g transform="{tf}">
  <path d="{outer}" fill="#000000" />
</g>"##
    )
}

#[cfg(test)]
mod tests {
    use super::{
        ceramic_markup, foam_markup, gingerbread_markup, glove_markup, hand_markup, kitsune_markup,
        HandArtParams, HandStyle, HAND_STYLES,
    };

    #[test]
    fn registry_ids_are_unique_and_append_only() {
        let ids: Vec<&str> = HAND_STYLES.iter().map(|binding| binding.id).collect();
        assert_eq!(
            ids,
            vec!["classic", "gingerbread", "kitsune", "ceramic", "foam"]
        );
        assert_eq!(
            HandStyle::from_id("gingerbread"),
            Some(HandStyle::GINGERBREAD)
        );
        assert_eq!(HandStyle::from_id("kitsune"), Some(HandStyle::KITSUNE));
        assert_eq!(HandStyle::from_id("ceramic"), Some(HandStyle::CERAMIC));
        assert_eq!(HandStyle::from_id("foam"), Some(HandStyle::FOAM_FINGER));
        assert_eq!(HandStyle::from_id("unknown"), None);
        assert_eq!(HandStyle::from_index(9), HandStyle::default());
    }

    #[test]
    fn every_style_owns_its_art_and_arm() {
        for style in HAND_STYLES {
            assert!(!style.label.is_empty());
            assert!(!(style.silhouette)().is_empty());
            assert!(!style.arm.path.is_empty());
        }
        assert_eq!(HandStyle::CLASSIC.binding().id, "classic");
        assert_eq!(HandStyle::GINGERBREAD.binding().id, "gingerbread");
        assert_eq!(HandStyle::KITSUNE.binding().id, "kitsune");
        assert_eq!(HandStyle::CERAMIC.binding().id, "ceramic");
        assert_eq!(HandStyle::FOAM_FINGER.binding().id, "foam");
    }

    #[test]
    fn the_default_hand_is_the_first_registry_row() {
        assert_eq!(HandStyle::default(), HandStyle::CLASSIC);
        assert_eq!(HandStyle::default().binding().id, HAND_STYLES[0].id);
    }

    #[test]
    fn gingerbread_keeps_the_fingertip_and_ink_look() {
        let params = HandArtParams::new(8.5, 6.5, 6.0);
        let classic = glove_markup(params);
        let gingerbread = gingerbread_markup(params);
        let fingertip = "M 76 108 L 76 34";
        assert!(classic.contains(fingertip));
        assert!(gingerbread.contains(fingertip));
        assert!(gingerbread.contains("#C19A6B"));
        assert!(gingerbread.contains("stroke=\"#000000\""));
        assert!(gingerbread.contains("stroke=\"#FFFFFF\""));
        assert_eq!(gingerbread.matches("<circle").count(), 3);
        assert!(gingerbread.contains("clip-path=\"url(#cookie-clip)\""));
        assert!(!gingerbread.contains("<rect"));
    }

    #[test]
    fn hand_markup_dispatches_to_the_registered_function() {
        let params = HandArtParams::new(6.5, 5.0, 5.0);
        assert_eq!(
            hand_markup(HandStyle::CLASSIC, params),
            glove_markup(params)
        );
        assert_eq!(
            hand_markup(HandStyle::GINGERBREAD, params),
            gingerbread_markup(params)
        );
        assert_eq!(
            hand_markup(HandStyle::KITSUNE, params),
            kitsune_markup(params)
        );
        assert_eq!(
            hand_markup(HandStyle::CERAMIC, params),
            ceramic_markup(params)
        );
        assert_eq!(
            hand_markup(HandStyle::FOAM_FINGER, params),
            foam_markup(params)
        );
    }
}
