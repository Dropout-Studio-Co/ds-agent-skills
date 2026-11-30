use crate::pagination::paginate;

pub const PAGE_SIZE: usize = 20;

pub struct OrderHistory<T> {
    pub page: usize,
    pub orders: Vec<T>,
}

pub fn order_history<T: Clone>(orders: &[T], page: usize) -> OrderHistory<T> {
    OrderHistory {
        page,
        orders: paginate(orders, page, PAGE_SIZE),
    }
}
