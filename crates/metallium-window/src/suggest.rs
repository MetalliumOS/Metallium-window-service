//! Words the keyboard offers while one is typed (`metallium_window::suggest`): the ways it may go on, and close ones for a slip of the finger. The keyboard
//! follows what **it** typed since the last space; it never reads the app's text, and forgets the word when the cursor is put somewhere else. Nothing changes by
//! itself: a word is typed only when it is tapped. Words typed twice that the list lacks are remembered until the keyboard restarts; never in a password.
use crate::keyboard::Key;
use crate::ui::{self, Frame, Ink, Tone};
use alloc::string::String;
use alloc::vec::Vec;
use metallium_draw::{FaceId, Rect};

/// Common English words, the commonest first.
const WORDS: &str = "the be to of and a in that have I it for not on with he as you do at this but his by from they we say her she or an will my one all would there their what so up out if about who get which go me when make can like time no just him know take people into year your good some could them see other than then now look only come its over think also back after use two how our work first well way even new want because any these give day most us is are was were been has had did said going went got made came took saw knew thought told found left put mean keep let begin seem help talk turn start show hear play run move live believe hold bring happen write provide sit stand lose pay meet include continue set learn change lead understand watch follow stop create speak read allow add spend grow open walk win offer remember love consider appear buy wait serve die send expect build stay fall cut reach kill remain suggest raise pass sell require report decide pull return explain hope develop carry break receive agree support hit produce eat cover catch draw choose cause point number group problem fact home water room mother area money story month lot right study book eye job word business issue side kind head house service friend father power hour game line end member law car city community name president team minute idea kid body information school face level office door health person art war history party result morning reason research girl guy moment air teacher force education foot boy age policy process music market sense nation plan college interest death experience effect class control care field development role effort rate heart drug show leader light voice wife police mind price report decision son view relationship town road arm difference value building action model season society tax director position player record paper space ground form event official matter center couple site project activity star table need court produce oil situation cost industry figure street image phone data picture practice piece land product doctor wall patient worker news test movie north support technology step baby computer type attention film republican tree source organization hair look century evidence window culture chance brother energy period course summer realize hundred available plant likely opportunity term short letter condition choice place rule daughter administration south husband floor campaign material population economy medical hospital church risk thousand fire future wrong involve defense increase security bank myself certainly west sport board seek per subject officer private rest behavior deal performance fight throw top quickly past goal bed order author fill represent focus foreign drop blood upon agency push nature color store reduce sound note fine before near movement page enter share common poor natural race concern series significant similar hot language each usually response dead rise animal factor decade article shoot east save seven artist away scene stock career despite central eight thus treatment beyond happy exactly protect approach lie size dog fund serious occur media ready sign thought list individual simple quality pressure accept answer resource determine prepare disease whatever success argue cup particularly amount ability staff recognize indicate character growth loss degree wonder attack herself region television box training pretty trade election physical lay general feeling standard bill message fail outside arrive analysis benefit sex forward lawyer present section environmental glass skill sister professor operation financial crime stage compare authority miss design sort act ten knowledge gun station blue strategy clearly discuss indeed truth song example democratic check environment leg dark various rather laugh guess executive prove hang entire rock claim remove manager enjoy network legal religious cold final main science green memory card above seat cell establish nice trial expert spring firm radio visit management avoid imagine tonight huge ball finish yourself theory impact respond statement maintain charge popular traditional onto reveal direction weapon employee cultural contain peace pain apply measure wide shake fly interview manage chair fish particular camera structure politics perform bit weight suddenly discover candidate production treat trip evening affect inside conference unit style adult worry range mention deep edge specific writer trouble necessary throughout challenge fear shoulder institution middle sea dream bar beautiful property instead improve stuff detail method somebody magazine hotel soldier reflect heavy sexual bag heat marriage tough sing surface purpose exist pattern whom skin agent owner machine gas ahead generation commercial address cancer item reality coach yard beat violence total tend investment discussion finger garden notice collection modern task partner positive civil kitchen consumer shot budget wish painting scientist safe agreement capital mouth nor victim newspaper threat responsibility smile attorney score account interesting audience rich dinner vote western relate travel debate prevent citizen majority none front born admit senior assume wind key professional mission fast alone customer suffer speech successful option participant southern fresh eventually forest video global senate reform access restaurant judge publish relation release bird opinion credit critical corner concerned recall version stare safety effective neighborhood original troop income directly hurt species immediately track basic strike sky freedom absolutely plane nobody achieve object attitude labor refer concept client powerful perfect nine therefore conduct announce conversation examine touch please attend completely variety sleep involved investigation nuclear researcher press conflict spirit replace british encourage argument camp brain feature afternoon weekend dozen possibility insurance department battle beginning date generally sorry crisis complete fan stick define easily hole element vision status normal chinese ship solution stone slowly scale university introduce driver attempt park spot lack ice boat drink sun distance wood handle truck mountain survey supposed tradition winter village refuse roll communication screen gain resident hide gold club farm potential presence independent district shape reader contract crowd christian express apartment willing strength previous band obviously horse interested target prison ride guard terms demand reporter deliver text tool wild vehicle observe flight facility understanding average emerge advantage quick leadership earn pound basis bright operate guest sample contribute tiny block protection settle feed collect additional highly identity title mostly lesson faith river promote living count unless marry tomorrow technique path ear shop folk principle survive lift border competition jump gather limit fit cry equipment worth associate critic warm aspect insist failure annual french comment responsible affair procedure regular spread chairman baseball soft ignore egg belief demonstrate anybody murder gift religion review editor engage coffee document speed cross influence anyway threaten commit female youth wave afraid quarter background native broad wonderful deny apparently slightly reaction twice suit perspective growing blow construction intelligence destroy cook connection burn shoe grade context committee hey mistake location clothes quiet dress promise aware neighbor function bone active extend chief combine wine below cool voter learning bus hell dangerous remind moral category relatively victory academic internet healthy negative following historical medicine tour depend photo finding grab direct classroom contact justice participate daily fair pair famous exercise knee flower tape hire familiar appropriate supply fully actor birth search tie democracy eastern primary yesterday circle device progress bottom island exchange clean studio train lady colleague application neck lean damage plastic tall plate hate otherwise writing male alive expression football intend chicken army abuse theater shut map extra session danger welcome domestic lots literature rain desire assessment injury respect northern nod paint fuel leaf dry russian instruction pool climb sweet engine fourth salt expand importance metal fat ticket software disappear corporate strange lip reading urban mental increasingly lunch educational somewhere farmer sugar planet favorite explore obtain enemy greatest complex surround athlete invite repeat carefully soul scientific impossible panel meaning mom married instrument predict weather presidential emotional commitment supreme bear pocket thin temperature surprise poll proposal consequence breath sight balance adopt minority straight connect works teaching belong aid advice okay photograph empty regional trail novel code somehow organize jury breast acknowledge theme storm union desk thanks fruit expensive yellow conclusion prime shadow struggle conclude analyst dance regulation being ring largely shift revenue mark locate county appearance package difficulty bridge recommend obvious basically email generate anymore propose thinking possibly trend visitor loan currently comfortable investor profit angry crew accident meal hearing traffic muscle notion capture prefer truly earth japanese chest thick cash museum beauty emergency unique internal ethnic link stress content select root nose declare appreciate actual bottle hardly setting launch file sick outcome ad defend duty sheet ought ensure catholic extremely extent component mix contribute hello thank tonight today soon later bye meet meeting great awesome cool love sure maybe never always sometimes often here where why yes yeah";

/// The word being typed, and what has been learned.
#[derive(Clone, Default)]
pub struct Suggest {
    word: String,
    learned: Vec<(String, u8)>,
}

/// At most this many learned words are kept.
const LEARNED_MAX: usize = 200;

/// Whether `a` and `b` are one slip apart: one letter missed, doubled, wrong, or two swapped.
fn one_slip(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let (ra, rb) = (&a[same..], &b[same..]);
    match (a.len() as isize - b.len() as isize, ra, rb) {
        (1, [_, rest @ ..], other) | (-1, other, [_, rest @ ..]) => rest == other,
        (0, [x, ta @ ..], [y, tb @ ..]) => x != y && (ta == tb || (ta.first() == Some(y) && tb.first() == Some(x) && ta[1..] == tb[1..])),
        _ => false,
    }
}

impl Suggest {
    /// The cursor went elsewhere, or typing ended.
    pub fn forget(&mut self) {
        self.word.clear();
    }

    /// The word so far is done (a space, a stop): one the list lacks is remembered.
    fn done(&mut self) {
        let w = core::mem::take(&mut self.word).to_lowercase();
        if w.chars().count() < 3 || WORDS.split(' ').any(|k| k.eq_ignore_ascii_case(&w)) {
            return;
        }
        match self.learned.iter_mut().find(|l| l.0 == w) {
            Some(l) => l.1 = l.1.saturating_add(1),
            None => {
                if self.learned.len() == LEARNED_MAX {
                    self.learned.remove(0);
                }
                self.learned.push((w, 1));
            }
        }
    }

    /// `key` was typed, `shift` saying that a letter was a capital.
    pub fn typed(&mut self, key: Key, shift: bool) {
        match key {
            Key::Char(c) if c.is_alphabetic() || (c == '\'' && !self.word.is_empty()) => {
                if shift {
                    self.word.extend(c.to_uppercase());
                } else {
                    self.word.push(c);
                }
            }
            Key::Char(_) | Key::Space | Key::Enter => self.done(),
            Key::Backspace => {
                self.word.pop();
            }
            _ => {}
        }
    }

    /// Up to three words to offer.
    pub fn words(&self) -> Vec<String> {
        let typed = self.word.to_lowercase();
        if typed.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<&str> = Vec::new();
        let known = || self.learned.iter().filter(|l| l.1 >= 2).map(|l| l.0.as_str()).chain(WORDS.split(' '));
        for w in known() {
            if found.len() < 3 && w.len() > typed.len() && w.to_lowercase().starts_with(&typed) && !found.contains(&w) {
                found.push(w);
            }
        }
        if typed.chars().count() >= 3 && !known().any(|w| w.eq_ignore_ascii_case(&typed)) {
            for w in known() {
                if found.len() < 3 && one_slip(&typed, &w.to_lowercase()) && !found.contains(&w) {
                    found.push(w);
                }
            }
        }
        let capital = self.word.chars().next().is_some_and(char::is_uppercase);
        found
            .into_iter()
            .map(|w| {
                let mut c = w.chars();
                match c.next() {
                    Some(first) if capital => first.to_uppercase().chain(c).collect(),
                    _ => String::from(w),
                }
            })
            .collect()
    }

    /// `word` was tapped: how many letters to take back, and what to type (with the space after it).
    pub fn accept(&mut self, word: &str) -> (usize, String) {
        let typed = core::mem::take(&mut self.word);
        let (back, mut out) = match word.strip_prefix(typed.as_str()) {
            Some(rest) => (0, String::from(rest)),
            None => (typed.chars().count(), String::from(word)),
        };
        out.push(' ');
        (back, out)
    }
}

/// Where the three words go in a strip.
pub fn places(strip: Rect) -> [Rect; 3] {
    let at = |i: i32| Rect::new(strip.x + strip.w * i / 3, strip.y, strip.w * (i + 1) / 3 - strip.w * i / 3 - 2, strip.h);
    [at(0), at(1), at(2)]
}

/// The strip over the keys, with its words.
pub fn draw(f: &mut Frame, strip: Rect, words: &[String], pressed: Option<usize>) {
    ui::fill_page(f.list(), strip, &[]);
    for (i, (r, w)) in places(strip).into_iter().zip(words).enumerate() {
        f.button(r, Tone::Card, "", pressed == Some(i));
        f.text_centered(r, FaceId::Title, Ink::Primary, w);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_word(s: &mut Suggest, w: &str) {
        for c in w.chars() {
            s.typed(Key::Char(c), false);
        }
    }

    #[test]
    fn a_word_is_finished_or_put_right_only_when_tapped() {
        let mut s = Suggest::default();
        assert!(s.words().is_empty());
        type_word(&mut s, "peop");
        assert_eq!(s.words()[0], "people");
        assert_eq!(s.accept("people"), (0, String::from("le ")), "only what is missing is typed");
        type_word(&mut s, "peolpe");
        assert!(s.words().contains(&String::from("people")), "two letters swapped");
        assert_eq!(s.accept("people"), (6, String::from("people ")));
        s.typed(Key::Char('w'), true);
        s.typed(Key::Char('h'), false);
        assert!(s.words()[0].starts_with('W'), "a capital stays one");
        s.forget();
        assert!(s.words().is_empty());
    }

    #[test]
    fn a_word_typed_twice_is_offered() {
        let mut s = Suggest::default();
        for _ in 0..2 {
            type_word(&mut s, "metallium");
            s.typed(Key::Space, false);
        }
        type_word(&mut s, "meta");
        assert_eq!(s.words()[0], "metallium");
    }

    #[test]
    fn one_slip_is_a_letter_missed_added_wrong_or_swapped() {
        for (a, b) in [("helo", "hello"), ("helllo", "hello"), ("hellp", "hello"), ("hlelo", "hello")] {
            assert!(one_slip(a, b), "{a} {b}");
        }
        assert!(!one_slip("hello", "hello"));
        assert!(!one_slip("help", "hello"));
    }
}
