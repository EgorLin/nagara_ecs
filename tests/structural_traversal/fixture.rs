use nagara_ecs::{Component, Tag, World};

pub struct Position(pub i32);
impl Component for Position {}

pub struct Active;
impl Component for Active {}
impl Tag for Active {}

pub fn world() -> World {
    World::builder().types::<Position>().tags::<Active>().build()
}
