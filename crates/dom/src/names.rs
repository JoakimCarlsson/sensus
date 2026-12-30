//! Names known at compile time.

/// Declares constants for static atoms and the table of their strings.
macro_rules! names {
    ($($ident:ident $string:literal)*) => {
        /// Positions of the static names.
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[repr(u32)]
        enum Position { $($ident),* }

        /// The strings of the static names, in atom order.
        pub(crate) const STATIC: &[&str] = &[$($string),*];

        /// Atoms of element, attribute and other names used by the engine.
        #[allow(missing_docs, non_upper_case_globals)]
        pub mod name {
            use super::Position;
            use crate::Atom;
            $(pub const $ident: Atom = Atom(Position::$ident as u32);)*
        }
    };
}

names! {
    empty ""
    a "a" abbr "abbr" acronym "acronym" address "address" applet "applet" area "area"
    article "article" aside "aside" audio "audio" b "b" base "base" basefont "basefont"
    bdi "bdi" bdo "bdo" bgsound "bgsound" big "big" blink "blink" blockquote "blockquote"
    body "body" br "br" button "button" canvas "canvas" caption "caption" center "center"
    cite "cite" code "code" col "col" colgroup "colgroup" command "command" content "content"
    data "data" datalist "datalist" dd "dd" del "del" details "details" dfn "dfn"
    dialog "dialog" dir "dir" div "div" dl "dl" dt "dt" em "em" embed "embed"
    fieldset "fieldset" figcaption "figcaption" figure "figure" font "font" footer "footer"
    form "form" frame "frame" frameset "frameset" h1 "h1" h2 "h2" h3 "h3" h4 "h4" h5 "h5"
    h6 "h6" head "head" header "header" hgroup "hgroup" hr "hr" html "html" i "i"
    iframe "iframe" image "image" img "img" input "input" ins "ins" isindex "isindex"
    kbd "kbd" keygen "keygen" label "label" legend "legend" li "li" link "link"
    listing "listing" main "main" map "map" mark "mark" marquee "marquee" menu "menu"
    menuitem "menuitem" meta "meta" meter "meter" nav "nav" nobr "nobr" noembed "noembed"
    noframes "noframes" noscript "noscript" object "object" ol "ol" optgroup "optgroup"
    option "option" output "output" p "p" param "param" picture "picture"
    plaintext "plaintext" pre "pre" progress "progress" q "q" rb "rb" rp "rp" rt "rt"
    rtc "rtc" ruby "ruby" s "s" samp "samp" script "script" search "search"
    section "section" select "select" selectedcontent "selectedcontent" slot "slot"
    small "small" source "source" spacer "spacer" span "span" strike "strike"
    strong "strong" style "style" sub "sub" summary "summary" sup "sup" svg "svg"
    table "table" tbody "tbody" td "td" template "template" textarea "textarea"
    tfoot "tfoot" th "th" thead "thead" time "time" title "title" tr "tr" track "track"
    tt "tt" u "u" ul "ul" var "var" video "video" wbr "wbr" xmp "xmp"
    math "math" mi "mi" mo "mo" mn "mn" ms "ms" mtext "mtext" mglyph "mglyph"
    malignmark "malignmark" annotation_xml "annotation-xml" foreignObject "foreignObject"
    desc "desc" circle "circle" clipPath "clipPath" defs "defs" ellipse "ellipse"
    filter "filter" g "g" line "line" linearGradient "linearGradient" marker "marker"
    mask "mask" path "path" pattern "pattern" polygon "polygon" polyline "polyline"
    radialGradient "radialGradient" rect "rect" stop "stop" symbol "symbol" text "text"
    textPath "textPath" tspan "tspan" use_ "use" view "view"
    accept "accept" accept_charset "accept-charset" accesskey "accesskey" action "action"
    align "align" alink "alink" alt "alt" async_ "async" autocomplete "autocomplete"
    autofocus "autofocus" autoplay "autoplay" axis "axis" background "background"
    bgcolor "bgcolor" border "border" bordercolor "bordercolor" cellpadding "cellpadding"
    cellspacing "cellspacing" charset "charset" checked "checked" class "class"
    clear "clear" codetype "codetype" color "color" cols "cols" colspan "colspan"
    compact "compact" contenteditable "contenteditable" controls "controls" coords "coords"
    crossorigin "crossorigin" datetime "datetime" declare "declare" default "default"
    defer "defer" direction "direction" dirname "dirname" disabled "disabled"
    download "download" draggable "draggable" enctype "enctype" encoding "encoding"
    event "event" face "face" fetchpriority "fetchpriority" for_ "for" formaction "formaction"
    formenctype "formenctype" formmethod "formmethod" formnovalidate "formnovalidate"
    formtarget "formtarget" headers "headers" height "height" hidden "hidden" high "high"
    href "href" hreflang "hreflang" hspace "hspace" http_equiv "http-equiv" id "id"
    imagesizes "imagesizes" imagesrcset "imagesrcset" inert "inert" inputmode "inputmode"
    integrity "integrity" is "is" ismap "ismap" itemid "itemid" itemprop "itemprop"
    itemref "itemref" itemscope "itemscope" itemtype "itemtype" kind "kind" lang "lang"
    language "language" list "list" loading "loading" loop_ "loop" low "low"
    marginheight "marginheight" marginwidth "marginwidth" max "max" maxlength "maxlength"
    media "media" method "method" min "min" minlength "minlength" multiple "multiple"
    muted "muted" name "name" nohref "nohref" nomodule "nomodule" nonce "nonce"
    noresize "noresize" noshade "noshade" novalidate "novalidate" nowrap "nowrap"
    open "open" optimum "optimum" part "part" ping "ping" placeholder "placeholder"
    playsinline "playsinline" popover "popover" popovertarget "popovertarget"
    popovertargetaction "popovertargetaction"
    poster "poster" preload "preload" readonly "readonly" referrerpolicy "referrerpolicy"
    rel "rel" required "required" rev "rev" reversed "reversed" role "role" rows "rows"
    rowspan "rowspan" rules "rules" sandbox "sandbox" scheme "scheme" scope "scope"
    scrolling "scrolling" selected "selected" shadowrootmode "shadowrootmode"
    shadowrootclonable "shadowrootclonable"
    shadowrootdelegatesfocus "shadowrootdelegatesfocus"
    shadowrootserializable "shadowrootserializable" shape "shape" size "size" sizes "sizes"
    spellcheck "spellcheck" src "src" srcdoc "srcdoc" srclang "srclang" srcset "srcset"
    start "start" step "step" tabindex "tabindex" target "target" translate "translate"
    type_ "type" usemap "usemap" valign "valign" value "value" valuetype "valuetype"
    version "version" vlink "vlink" vspace "vspace" width "width" wrap "wrap"
    x "x" y "y" cx "cx" cy "cy" r "r" rx "rx" ry "ry" x1 "x1" y1 "y1" x2 "x2" y2 "y2"
    d "d" points "points" transform "transform" viewBox "viewBox" fill "fill"
    stroke "stroke" opacity "opacity" offset "offset" definitionURL "definitionURL"
    preserveAspectRatio "preserveAspectRatio" xmlns "xmlns" xlink "xlink" xml "xml"
}
