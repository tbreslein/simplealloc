// growable arena allocator that forms a linked list of potentially
// multiple dynamic_bump allocators. when an allocation does not fit into
// the current node, a new node is allocated with at least a certain growth
// factor (with the factor being increased until the allocation fits).
// when the arena is reset, all but the largest nodes are deallocated, and
// the pointer in the remaining node is set to the start of that node.
// TODO

pub mod scratch {}
