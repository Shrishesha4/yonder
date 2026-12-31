//! Names for people: a star and a constellation, picked at random. A name says nothing about who someone is.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Names of stars, as the International Astronomical Union lists them
pub const STARS: [&str; 128] = [
    "Achernar",
    "Adhara",
    "Albireo",
    "Alcor",
    "Alcyone",
    "Aldebaran",
    "Alderamin",
    "Algedi",
    "Algenib",
    "Algieba",
    "Algol",
    "Alhena",
    "Alioth",
    "Alkaid",
    "Alkes",
    "Almach",
    "Alnair",
    "Alnilam",
    "Alnitak",
    "Alphard",
    "Alphecca",
    "Alpheratz",
    "Alrescha",
    "Alshain",
    "Altair",
    "Aludra",
    "Ankaa",
    "Antares",
    "Arcturus",
    "Arneb",
    "Ascella",
    "Aspidiske",
    "Atlas",
    "Atria",
    "Avior",
    "Bellatrix",
    "Betelgeuse",
    "Canopus",
    "Capella",
    "Caph",
    "Castor",
    "Celaeno",
    "Chara",
    "Cursa",
    "Dabih",
    "Deneb",
    "Denebola",
    "Diadem",
    "Diphda",
    "Dubhe",
    "Electra",
    "Elnath",
    "Eltanin",
    "Enif",
    "Errai",
    "Fomalhaut",
    "Furud",
    "Gacrux",
    "Giedi",
    "Gienah",
    "Gomeisa",
    "Hadar",
    "Hamal",
    "Homam",
    "Izar",
    "Kitalpha",
    "Kochab",
    "Kornephoros",
    "Kraz",
    "Lesath",
    "Maia",
    "Markab",
    "Matar",
    "Mebsuta",
    "Megrez",
    "Meissa",
    "Menkar",
    "Menkent",
    "Merak",
    "Merope",
    "Miaplacidus",
    "Mimosa",
    "Mintaka",
    "Mira",
    "Mirach",
    "Mirfak",
    "Mirzam",
    "Mizar",
    "Muphrid",
    "Naos",
    "Nashira",
    "Navi",
    "Nihal",
    "Nunki",
    "Peacock",
    "Phact",
    "Phecda",
    "Pherkad",
    "Pleione",
    "Polaris",
    "Pollux",
    "Porrima",
    "Procyon",
    "Propus",
    "Rasalhague",
    "Regulus",
    "Rigel",
    "Ruchbah",
    "Sabik",
    "Sadalmelik",
    "Sadalsuud",
    "Sadr",
    "Saiph",
    "Scheat",
    "Schedar",
    "Shaula",
    "Sheliak",
    "Sheratan",
    "Sirius",
    "Spica",
    "Sulafat",
    "Tarazed",
    "Taygeta",
    "Thuban",
    "Unukalhai",
    "Vega",
    "Vindemiatrix",
    "Wezen",
];

/// The constellations whose names are one word
pub const CONSTELLATIONS: [&str; 64] = [
    "Andromeda",
    "Antlia",
    "Apus",
    "Aquarius",
    "Aquila",
    "Ara",
    "Aries",
    "Auriga",
    "Boötes",
    "Caelum",
    "Camelopardalis",
    "Capricornus",
    "Carina",
    "Cassiopeia",
    "Centaurus",
    "Cepheus",
    "Cetus",
    "Circinus",
    "Columba",
    "Corvus",
    "Crater",
    "Crux",
    "Cygnus",
    "Delphinus",
    "Dorado",
    "Draco",
    "Equuleus",
    "Eridanus",
    "Fornax",
    "Gemini",
    "Grus",
    "Hercules",
    "Horologium",
    "Hydra",
    "Hydrus",
    "Indus",
    "Lacerta",
    "Leo",
    "Lepus",
    "Libra",
    "Lupus",
    "Lynx",
    "Lyra",
    "Mensa",
    "Monoceros",
    "Musca",
    "Norma",
    "Octans",
    "Ophiuchus",
    "Orion",
    "Pavo",
    "Pegasus",
    "Perseus",
    "Phoenix",
    "Pictor",
    "Pisces",
    "Puppis",
    "Pyxis",
    "Reticulum",
    "Sagitta",
    "Sagittarius",
    "Scorpius",
    "Sculptor",
    "Volans",
];

/// Only names from the lists can be sent, so nobody can call themselves something that misleads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "(u8, u8)", into = "(u8, u8)")]
pub struct Name {
    star: u8,
    constellation: u8,
}

impl From<Name> for (u8, u8) {
    fn from(n: Name) -> Self {
        (n.star, n.constellation)
    }
}

impl TryFrom<(u8, u8)> for Name {
    type Error = &'static str;
    fn try_from((star, constellation): (u8, u8)) -> Result<Self, Self::Error> {
        let known = (star as usize) < STARS.len() && (constellation as usize) < CONSTELLATIONS.len();
        if known { Ok(Self { star, constellation }) } else { Err("This is no name of a star") }
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", STARS[self.star as usize], CONSTELLATIONS[self.constellation as usize])
    }
}

impl Name {
    pub fn random() -> Self {
        let [star, constellation] = crate::random::<2>();
        // Both lists are as long as a power of two, so every name is as likely as the others.
        Self { star: star % STARS.len() as u8, constellation: constellation % CONSTELLATIONS.len() as u8 }
    }
}

/// Three stars that both people see when nobody is between them. The chance that someone gets the same by luck is one
/// in two million, and they only get one try.
pub fn check(bytes: &[u8; 32]) -> [&'static str; 3] {
    [0, 1, 2].map(|i| STARS[bytes[i] as usize % STARS.len()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_is_there_once() {
        for list in [&STARS[..], &CONSTELLATIONS[..]] {
            assert!(list.is_sorted_by(|a, b| a < b), "in order, and none of them twice");
        }
    }

    #[test]
    fn only_known_names_are_read() {
        let name = Name::random();
        let sent = postcard::to_stdvec(&name).unwrap();
        assert_eq!(postcard::from_bytes::<Name>(&sent).unwrap(), name);
        assert!(postcard::from_bytes::<Name>(&[200, 1]).is_err());
        assert!(postcard::from_bytes::<Name>(&[1, 64]).is_err());
        assert_eq!(Name { star: 125, constellation: 42 }.to_string(), "Vega Lyra");
    }
}
